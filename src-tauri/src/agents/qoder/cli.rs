//! 定位 Qoder 启动器，并以它 `--help` 公布的选项判断能否恢复和分叉会话。
use crate::agents::{find_executable, is_executable};
use std::collections::BTreeMap;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(super) struct Launcher {
    pub path: PathBuf,
    pub can_fork: bool,
}

/// 支持 `--resume` 的启动器。探测需要启动 CLI，每个启动器路径在进程内只探测一次。
pub(super) fn launcher(edition: &str, root: &Path) -> Option<Launcher> {
    static PROBES: Mutex<BTreeMap<PathBuf, Option<bool>>> = Mutex::new(BTreeMap::new());
    let path = find(edition, root)?;
    let probed = *PROBES.lock().unwrap_or_else(|e| e.into_inner())
        .entry(path.clone())
        .or_insert_with_key(|path| probe(path));
    probed.map(|can_fork| Launcher { path, can_fork })
}

fn find(edition: &str, root: &Path) -> Option<PathBuf> {
    let (binary, launchers): (&str, &[&str]) = match edition {
        "qoder-cn" => ("qoderclicn", &["qodercn", "qoder-cn"]),
        _ => ("qodercli", &["qoder"]),
    };
    let local = root.join("bin").join(binary).join(binary);
    find_executable(binary)
        .or_else(|| is_executable(&local).then_some(local))
        .or_else(|| launchers.iter().find_map(|name| {
            let entry = root.join("entry").join(name);
            is_executable(&entry).then_some(entry).or_else(|| find_executable(name))
        }))
}

/// 未公布 `--resume` 时为 None，否则返回是否也支持 `--fork-session`。
fn probe(bin: &Path) -> Option<bool> {
    let help = read_help(bin)?;
    let option = |name| {
        help.split(|c: char| c.is_whitespace() || ",=[]".contains(c))
            .any(|word| word == name)
    };
    option("--resume").then(|| option("--fork-session"))
}

fn read_help(bin: &Path) -> Option<String> {
    // 启动器可能只装了桌面端，或在等待初始化。探测失败不能阻塞整个会话列表。
    let mut output = tempfile::tempfile().ok()?;
    let mut child = Command::new(bin)
        .arg("--help")
        .stdin(Stdio::null())
        .stdout(output.try_clone().ok()?)
        .stderr(output.try_clone().ok()?)
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(15)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    output.rewind().ok()?;
    let mut help = String::new();
    output.take(128 * 1024).read_to_string(&mut help).ok()?;
    Some(help)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_only_reports_advertised_resume_modes() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let launcher = dir.path().join("qodercli");
        for (help, status, expected) in [
            ("--resume ID --fork-session", 0, Some(true)),
            ("-r, --resume=ID", 0, Some(false)),
            ("--resume-mode", 0, None),
            ("CLI is not installed", 127, None),
        ] {
            std::fs::write(&launcher, format!("#!/bin/sh\necho '{help}'\nexit {status}\n")).unwrap();
            std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(probe(&launcher), expected);
        }
    }
}
