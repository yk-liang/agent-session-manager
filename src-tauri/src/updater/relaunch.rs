//! macOS 安全重启辅助。
//! `tauri-plugin-single-instance` 在 macOS 上若旧进程尚未完全退出就启动新进程，
//! 新实例可能命中旧 socket 并立即退出；这里通过分离式等待脚本确保旧 PID 退出后再由 LaunchServices 拉起新 `.app`，
//! 并将超时或 `open` 错误写入私有诊断日志便于排查。

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// 最多等待 15 秒（150 × 0.1s）待旧进程退出；诊断日志写入按尽力而为处理，绝不因日志路径不可写而阻断 `/usr/bin/open`。
const RELAUNCH_SCRIPT: &str = r#"
pid="$1"
app="$2"
log_file="$3"
i=0
while /bin/kill -0 "$pid" 2>/dev/null && [ "$i" -lt 150 ]; do
  /bin/sleep 0.1
  i=$((i + 1))
done
if /bin/kill -0 "$pid" 2>/dev/null; then
  { printf 'Timed out waiting for pid %s to exit before reopening %s\n' "$pid" "$app"; } >>"$log_file" 2>/dev/null || true
  exit 1
fi
err_output=$(/usr/bin/open "$app" 2>&1)
status=$?
if [ "$status" -ne 0 ]; then
  { printf 'Failed to open updated app %s (exit %s): %s\n' "$app" "$status" "$err_output"; } >>"$log_file" 2>/dev/null || true
  exit "$status"
fi
"#;

pub fn relaunch_log_path() -> PathBuf {
    std::env::temp_dir().join("agent-session-manager-relaunch.log")
}

fn build_relaunch_args(
    app_bundle: &Path,
    current_pid: u32,
    log_file: &Path,
) -> Result<Vec<OsString>, String> {
    if app_bundle.extension().and_then(|s| s.to_str()) != Some("app") || !app_bundle.is_dir() {
        return Err("无法定位待重启的应用包路径，请手动重新打开应用。".into());
    }
    Ok(vec![
        OsString::from("-c"),
        OsString::from(RELAUNCH_SCRIPT),
        OsString::from("--"),
        OsString::from(current_pid.to_string()),
        app_bundle.as_os_str().to_os_string(),
        log_file.as_os_str().to_os_string(),
    ])
}

/// 启动与父进程会话隔离的重启辅助进程，待 `current_pid` 退出后打开新替换的 `.app`。
#[cfg(target_os = "macos")]
pub fn spawn_relaunch_after_exit(app_bundle: &Path, current_pid: u32) -> Result<(), String> {
    use std::os::unix::process::CommandExt;

    let log_file = relaunch_log_path();
    let args = build_relaunch_args(app_bundle, current_pid, &log_file)?;
    let mut command = Command::new("/bin/sh");
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    // SAFETY: `setsid` 是异步信号安全函数，用于让重启辅助进程脱离当前进程组，
    // 防止主进程退出时连带向子进程发送终止信号。
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }

    command.spawn().map_err(|error| {
        eprintln!("Failed to spawn post-update relaunch helper: {error}");
        "新版本已完成替换安装，但自动重启失败。你可以再次尝试重启，或手动退出后重新打开应用。".to_string()
    })?;
    Ok(())
}

#[cfg(not(target_os = "macos"))]
pub fn spawn_relaunch_after_exit(_app_bundle: &Path, _current_pid: u32) -> Result<(), String> {
    Err("新版本已完成替换安装，但当前系统不支持自动重启，请手动退出后重新打开应用。".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_app_or_missing_path() {
        let log = Path::new("/tmp/relaunch.log");
        assert!(build_relaunch_args(Path::new("/tmp/not-an-app"), 1234, log).is_err());
        assert!(build_relaunch_args(Path::new("/tmp/does-not-exist-99999.app"), 1234, log).is_err());
    }

    #[test]
    fn passes_app_path_and_log_as_positional_arguments_without_interpolation() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Agent Session Manager's.app");
        let log = dir.path().join("relaunch.log");
        std::fs::create_dir(&app).unwrap();
        let args = build_relaunch_args(&app, 4242, &log).unwrap();
        assert_eq!(args[0], OsString::from("-c"));
        assert_eq!(args[2], OsString::from("--"));
        assert_eq!(args[3], OsString::from("4242"));
        assert_eq!(args[4], app.as_os_str());
        assert_eq!(args[5], log.as_os_str());
    }

    #[cfg(unix)]
    #[test]
    fn unwritable_log_file_does_not_prevent_open_command_from_running() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("opened.txt");
        let missing_log = dir.path().join("no-such-dir/relaunch.log");
        // 将脚本中的 `/usr/bin/open "$app"` 替换为写入 marker 文件，验证即使日志路径不可写也不会阻断启动动作。
        let test_script = RELAUNCH_SCRIPT.replace(
            r#"/usr/bin/open "$app""#,
            r#"/usr/bin/touch "$app""#,
        );
        let status = Command::new("/bin/sh")
            .args(["-c", &test_script, "--", "99999999"])
            .arg(&marker)
            .arg(&missing_log)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(marker.is_file());
    }
}
