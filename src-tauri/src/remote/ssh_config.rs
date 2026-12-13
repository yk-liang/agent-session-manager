//! 解析 ~/.ssh/config 的 Host 别名，跟随 Include，忽略通配、否定与 Match 块。
use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const MAX_INCLUDE_DEPTH: usize = 16;

/// 按出现顺序返回 `home/.ssh/config`（含 Include）中可直接连接的 Host 别名。
pub fn hosts(home: &Path) -> Result<Vec<String>, String> {
    let ssh_dir = home.join(".ssh");
    let mut parser = Parser {
        home,
        ssh_dir: &ssh_dir,
        seen: HashSet::new(),
        aliases: Vec::new(),
    };
    parser.parse(&ssh_dir.join("config"), 0)?;
    Ok(parser.aliases)
}

struct Parser<'a> {
    home: &'a Path,
    ssh_dir: &'a Path,
    seen: HashSet<String>,
    aliases: Vec<String>,
}

impl Parser<'_> {
    fn parse(&mut self, path: &Path, depth: usize) -> Result<(), String> {
        if depth > MAX_INCLUDE_DEPTH {
            return Ok(());
        }
        let content = match fs::read_to_string(path) {
            Ok(content) => content,
            Err(error) if error.kind() == ErrorKind::NotFound || depth > 0 => return Ok(()),
            Err(error) => return Err(format!("无法读取 SSH 配置 {}：{error}", path.display())),
        };
        let mut in_match = false;
        for line in content.lines().map(str::trim) {
            if line.starts_with('#') {
                continue;
            }
            let Some((keyword, rest)) = split_directive(line) else {
                continue;
            };
            if keyword.eq_ignore_ascii_case("match") {
                in_match = true;
            } else if keyword.eq_ignore_ascii_case("host") {
                in_match = false;
                for token in tokenize(rest) {
                    if !token.contains(['*', '?', '!']) && self.seen.insert(token.clone()) {
                        self.aliases.push(token);
                    }
                }
            } else if keyword.eq_ignore_ascii_case("include") && !in_match {
                for pattern in tokenize(rest) {
                    for included in expand_include_paths(&self.resolve_include(&pattern)) {
                        self.parse(&included, depth + 1)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn resolve_include(&self, pattern: &str) -> PathBuf {
        if pattern == "~" {
            return self.home.to_path_buf();
        }
        if let Some(rest) = pattern.strip_prefix("~/") {
            return self.home.join(rest);
        }
        self.ssh_dir.join(pattern)
    }
}

fn split_directive(line: &str) -> Option<(&str, &str)> {
    let idx = line.find(|ch: char| ch.is_ascii_whitespace() || ch == '=')?;
    let keyword = &line[..idx];
    let rest = line[idx..].trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest).trim();
    (!keyword.is_empty() && !rest.is_empty()).then_some((keyword, rest))
}

fn tokenize(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch.is_ascii_whitespace() {
            chars.next();
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }
        if ch == '#' && current.is_empty() {
            break;
        }
        if ch == '"' {
            chars.next();
            for next in chars.by_ref() {
                if next == '"' {
                    break;
                }
                current.push(next);
            }
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(ch);
        chars.next();
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn expand_include_paths(pattern: &Path) -> Vec<PathBuf> {
    let text = pattern.to_string_lossy();
    if text.contains(['*', '?', '[']) {
        // 与 OpenSSH glob(3) 一致：通配符不跨路径分隔符，也不匹配以 '.' 开头的隐藏文件。
        let options = glob::MatchOptions {
            require_literal_leading_dot: true,
            require_literal_separator: true,
            ..Default::default()
        };
        let mut paths: Vec<PathBuf> = glob::glob_with(&text, options)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|path| path.is_file())
            .collect();
        paths.sort();
        paths
    } else if pattern.is_file() {
        vec![pattern.to_path_buf()]
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_include_wildcards_multi_alias_match_and_deduplicates_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let ssh = home.join(".ssh");
        let conf_d = ssh.join("conf.d");
        let extra = home.join("extra-ssh");
        fs::create_dir_all(&conf_d).unwrap();
        fs::create_dir_all(&extra).unwrap();

        fs::write(
            conf_d.join("01-work.conf"),
            r#"
            Host alpha beta *.internal !blocked
                User dev
            Host alpha
                Port 2222
            "#,
        )
        .unwrap();
        fs::write(
            conf_d.join("02-gpu.conf"),
            r#"
            Host=gpu-1 gpu-?
                HostName 10.0.0.9
            Include conf.d/02-gpu.conf
            "#,
        )
        .unwrap();
        fs::write(extra.join("tilde.conf"), "Host tilde-box\n  User ops\n").unwrap();
        fs::write(extra.join("99-ignored.conf"), "Host inside-match-include\n").unwrap();
        fs::write(conf_d.join(".disabled.conf"), "Host hidden-should-not-match\n").unwrap();
        fs::write(conf_d.join(".explicit.conf"), "Host hidden-explicit\n").unwrap();

        let main = ssh.join("config");
        fs::write(
            &main,
            r#"
            Host first-host
                HostName 10.0.0.1

            Include conf.d/*.conf
            Include conf.d/.explicit.conf
            Include ~/extra-ssh/tilde.conf
            Include conf.d/nonexistent-*.conf

            Match host *.corp exec "test 1 = 1"
                Include ~/extra-ssh/99-ignored.conf
                User corp

            Host last-host first-host *
                HostName 10.0.0.2
            "#,
        )
        .unwrap();

        assert_eq!(
            hosts(home).unwrap(),
            vec![
                "first-host",
                "alpha",
                "beta",
                "gpu-1",
                "hidden-explicit",
                "tilde-box",
                "last-host"
            ]
        );
    }

    #[test]
    fn missing_ssh_config_returns_empty_list() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(hosts(dir.path()).unwrap(), Vec::<String>::new());
    }
}
