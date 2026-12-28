//! Claude Code 插件：每个配置目录各有一份本地市场，注册与移除都交给官方 CLI，不直接改写用户设置。

use super::{
    config_root, env_value, is_signed, private_dir, read_optional, render, signed, write_atomic, Integration,
    State,
};
use semver::Version;
use serde_json::{json, Value};
use std::fs;
use std::os::unix::{fs::PermissionsExt, process::CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const MARKET: &str = "asm-local";
const PLUGIN: &str = "asm-ephemeral";
const PLUGIN_ID: &str = "asm-ephemeral@asm-local";
const VERSION: &str = "1.0.0";
const CLI_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Claude {
    config: PathBuf,
    /// 仅在用户设置了 CLAUDE_CONFIG_DIR 时传给 CLI，显式传入默认值会改变它读取的文件位置。
    custom_config: bool,
    market: PathBuf,
    files: [(&'static str, String); 4],
}

struct Registration {
    plugin: Option<bool>,
    market: Market,
}

#[derive(PartialEq)]
enum Market {
    Missing,
    Owned,
    Foreign,
}

impl Claude {
    pub fn locate() -> Result<Self, String> {
        let configured = env_value("CLAUDE_CONFIG_DIR").and_then(|value| {
            value.split(',').map(str::trim).find(|path| !path.is_empty()).map(str::to_owned)
        });
        let config = config_root(configured.as_deref(), ".claude")?;
        let script = render(include_str!("claude.js"), "claude")?;
        Ok(Self::new(config, configured.is_some(), &script))
    }

    fn new(config: PathBuf, custom_config: bool, script: &str) -> Self {
        Self { market: config.join(PLUGIN), config, custom_config, files: market_files(signed(script)) }
    }

    fn registration(&self) -> Result<Registration, String> {
        let settings = read_json(&self.config.join("settings.json"))?;
        let known = read_json(&self.config.join("plugins/known_marketplaces.json"))?;
        let mut market = Market::Missing;
        for entry in [&settings["extraKnownMarketplaces"][MARKET], &known[MARKET]] {
            if entry.is_null() {
                continue;
            }
            let owned =
                entry["source"]["path"].as_str().is_some_and(|path| same_path(Path::new(path), &self.market));
            if !owned {
                market = Market::Foreign;
                break;
            }
            market = Market::Owned;
        }
        Ok(Registration { plugin: settings["enabledPlugins"][PLUGIN_ID].as_bool(), market })
    }

    fn unregister(&self) -> Result<(), String> {
        let Registration { plugin, market } = self.registration()?;
        if market == Market::Foreign {
            return Ok(());
        }
        if plugin.is_some() {
            self.run(&["plugin", "uninstall", PLUGIN_ID])?;
        }
        if market == Market::Owned {
            self.run(&["plugin", "marketplace", "remove", MARKET])?;
        }
        Ok(())
    }

    /// 返回应用写入的内容，文件不存在时为 None；用户修改过或经符号链接指向别处的文件返回 Err。
    fn managed_content(&self, name: &str, expected: &str) -> Result<Option<String>, String> {
        let path = self.market.join(name);
        let linked = path.ancestors().take_while(|part| part.starts_with(&self.market)).any(Path::is_symlink);
        if !linked {
            let content = read_optional(&path)?;
            if content.as_ref().is_none_or(|content| content == expected || is_signed(content)) {
                return Ok(content);
            }
        }
        Err(format!("插件文件不由本应用管理或已被修改，请先移走：{}", path.display()))
    }

    fn check_files(&self) -> Result<(), String> {
        self.files.iter().try_for_each(|(name, expected)| self.managed_content(name, expected).map(drop))
    }

    fn is_current(&self) -> bool {
        self.files.iter().all(|(name, expected)| {
            self.managed_content(name, expected).is_ok_and(|content| content.as_ref() == Some(expected))
        })
    }

    /// 只删除内容未变的托管文件，以及因此变空的目录。
    fn remove_files(&self) -> Result<(), String> {
        for (name, expected) in &self.files {
            if !matches!(self.managed_content(name, expected), Ok(Some(_))) {
                continue;
            }
            let path = self.market.join(name);
            fs::remove_file(&path).map_err(|error| format!("无法移除 {}：{error}", path.display()))?;
            for dir in path.ancestors().skip(1).take_while(|dir| dir.starts_with(&self.market)) {
                if fs::remove_dir(dir).is_err() {
                    break;
                }
            }
        }
        Ok(())
    }

    fn run(&self, args: &[&str]) -> Result<(), String> {
        let mut dirs = self.executable_dirs();
        let cli = dirs
            .iter()
            .map(|dir| dir.join("claude"))
            .find(|path| is_executable(path))
            .ok_or("找不到 Claude Code 命令行程序，请确认已安装 claude")?;
        // GUI 应用的 PATH 不含 node 等运行时，优先使用与 claude 同目录的版本。
        dirs.insert(0, cli.parent().unwrap_or(Path::new("/")).to_path_buf());
        let path = std::env::join_paths(dirs).map_err(|error| error.to_string())?;

        let mut command = Command::new(cli);
        command
            .args(args)
            .current_dir("/")
            .env("PATH", path)
            .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        if self.custom_config {
            command.env("CLAUDE_CONFIG_DIR", &self.config);
        }
        let mut child = command.spawn().map_err(|error| format!("无法运行 Claude Code：{error}"))?;
        let deadline = Instant::now() + CLI_TIMEOUT;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                _ => {
                    // claude 可能是启动脚本，需要连同它的子进程一起结束。
                    unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
                    let _ = child.wait();
                    return Err("Claude Code 未在限定时间内完成操作，请重试".into());
                }
            }
        };
        if status.success() {
            return Ok(());
        }
        let args: Vec<_> = args.iter().map(|arg| asm_core::shell_quote(arg)).collect();
        Err(format!("Claude Code 操作失败，可在终端运行以下命令查看原因：claude {}", args.join(" ")))
    }

    /// 继承的 PATH 可能含开发环境注入的项目目录，排除后再补充 GUI 应用缺少的常见安装位置。
    fn executable_dirs(&self) -> Vec<PathBuf> {
        let inherited = std::env::var_os("PATH").unwrap_or_default();
        let mut dirs: Vec<_> = std::env::split_paths(&inherited)
            .filter(|dir| dir.is_absolute() && !dir.iter().any(|part| part == "node_modules"))
            .collect();
        dirs.push(self.config.join("local"));
        if let Some(home) = dirs::home_dir() {
            for dir in [".local/bin", ".bun/bin", ".npm-global/bin", ".volta/bin"] {
                dirs.push(home.join(dir));
            }
            dirs.extend(nvm_dirs(&home));
        }
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
        dirs
    }
}

impl Integration for Claude {
    fn path(&self) -> &Path {
        &self.market
    }

    fn state(&self) -> Result<State, String> {
        let Registration { plugin, market } = self.registration()?;
        match market {
            Market::Foreign => Err(format!(
                "Claude Code 中的插件市场名称 {MARKET} 已被其他来源使用，无法启用采集组件，现有市场不会被改动"
            )),
            Market::Owned if plugin == Some(true) && self.is_current() => Ok(State::Enabled),
            Market::Owned => Ok(State::Outdated),
            Market::Missing => self.check_files().map(|()| State::Disabled),
        }
    }

    fn install(&self) -> Result<(), String> {
        if self.state()? == State::Enabled {
            return Ok(());
        }
        self.check_files()?;
        let market = self.market.to_str().ok_or("Claude Code 配置目录不是有效的 UTF-8 路径")?;
        private_dir(&self.market)?;
        // 残留登记可能已无法正常卸载，清理失败时仍继续安装。
        let _ = self.unregister();
        for (name, content) in &self.files {
            write_atomic(&self.market.join(name), content)?;
        }
        self.run(&["plugin", "install", PLUGIN, "--marketplace", market, "--json"]).inspect_err(|_| {
            let _ = self.unregister();
        })
    }

    fn uninstall(&self) -> Result<(), String> {
        self.unregister()?;
        self.remove_files()
    }
}

/// nvm 各 Node 版本的 bin 目录，新版本在前。
fn nvm_dirs(home: &Path) -> Vec<PathBuf> {
    let mut versions: Vec<(Version, PathBuf)> = fs::read_dir(home.join(".nvm/versions/node"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let version = Version::parse(entry.file_name().to_str()?.strip_prefix('v')?).ok()?;
            Some((version, entry.path().join("bin")))
        })
        .collect();
    versions.sort_unstable_by(|left, right| right.cmp(left));
    versions.into_iter().map(|(_, dir)| dir).collect()
}

fn market_files(script: String) -> [(&'static str, String); 4] {
    [
        (
            ".claude-plugin/marketplace.json",
            json!({
                "name": MARKET,
                "owner": { "name": "Agent Session Manager" },
                "plugins": [{ "name": PLUGIN, "source": "./plugin", "version": VERSION }],
            })
            .to_string(),
        ),
        ("plugin/.claude-plugin/plugin.json", json!({ "name": PLUGIN, "version": VERSION }).to_string()),
        ("plugin/hooks/hooks.json", json!({ "modules": ["./register.js"] }).to_string()),
        ("plugin/hooks/register.js", script),
    ]
}

fn read_json(path: &Path) -> Result<Value, String> {
    match read_optional(path)?.filter(|content| !content.trim().is_empty()) {
        None => Ok(Value::Null),
        Some(content) => serde_json::from_str(&content)
            .map_err(|error| format!("{} 不是有效的 JSON，请先修复：{error}", path.display())),
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    left == right
        || matches!((left.canonicalize(), right.canonicalize()), (Ok(left), Ok(right)) if left == right)
}

fn is_executable(path: &Path) -> bool {
    path.metadata().is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_owned_registrations_and_unmodified_files_are_managed() {
        let dir = tempfile::tempdir().unwrap();
        let claude = Claude::new(dir.path().join("config"), true, "script");
        let other = Claude::new(dir.path().join("other"), true, "script");
        assert_eq!(claude.state(), Ok(State::Disabled));
        let script = claude.market.join("plugin/hooks/register.js");

        let register = |market: &Path, enabled: bool| {
            let settings = json!({
                "enabledPlugins": { PLUGIN_ID: enabled },
                "extraKnownMarketplaces": { MARKET: { "source": { "source": "directory", "path": market } } },
            });
            write_atomic(&claude.config.join("settings.json"), &settings.to_string()).unwrap();
        };
        register(&claude.market, true);
        assert_eq!(claude.state(), Ok(State::Outdated));
        for installed in [&claude, &other] {
            for (name, content) in &installed.files {
                write_atomic(&installed.market.join(name), content).unwrap();
            }
        }
        assert_eq!(claude.state(), Ok(State::Enabled));
        register(&claude.market, false);
        assert_eq!(claude.state(), Ok(State::Outdated));

        register(&other.market, true);
        let settings = claude.config.join("settings.json");
        let before = fs::read_to_string(&settings).unwrap();
        fs::write(&script, "edited").unwrap();
        fs::write(claude.market.join("notes.txt"), "mine").unwrap();
        assert!(claude.state().is_err());
        assert!(claude.install().is_err());
        claude.uninstall().unwrap();
        assert_eq!(fs::read_to_string(&settings).unwrap(), before);
        assert_eq!(fs::read_to_string(&script).unwrap(), "edited");
        assert!(claude.market.join("notes.txt").exists());
        assert!(!claude.market.join(".claude-plugin").exists());
        assert!(other.is_current());

        fs::remove_file(&settings).unwrap();
        assert!(claude.install().is_err());
        assert_eq!(fs::read_to_string(&script).unwrap(), "edited");

        fs::remove_dir_all(claude.market.join("plugin")).unwrap();
        assert_eq!(claude.state(), Ok(State::Disabled));
        std::os::unix::fs::symlink(dir.path(), claude.market.join("plugin")).unwrap();
        assert!(claude.install().is_err());
        assert!(!dir.path().join("hooks").exists());
    }
}
