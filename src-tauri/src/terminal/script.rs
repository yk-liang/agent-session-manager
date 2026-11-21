use crate::agents::shell_quote;
use std::fs::{self, DirBuilder, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tempfile::TempPath;

const PREFIX: &str = "resume-";
const SUFFIX: &str = ".command";
const RANDOM_LEN: usize = 12;
const EXPIRES_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_SCRIPT_BYTES: usize = 16 * 1024;

pub(super) fn private_directory() -> Result<PathBuf, String> {
    let directory = dirs::cache_dir()
        .ok_or("找不到用户缓存目录")?
        .join("com.liangyukun.agent-session-manager/terminal-resume-v1");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)
        .map_err(|err| format!("无法创建终端启动目录：{err}"))?;
    ensure_private(&directory)?;
    Ok(directory)
}

fn ensure_private(directory: &Path) -> Result<(), String> {
    // Reject symlinks, other owners and directories accessible to other users.
    let meta =
        fs::symlink_metadata(directory).map_err(|err| format!("无法读取终端启动目录：{err}"))?;
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err("终端启动目录不是当前用户的私有目录。".into());
    }
    Ok(())
}

pub(super) fn create(
    directory: &Path,
    command: &str,
    cwd: Option<&str>,
) -> Result<TempPath, String> {
    if command.contains('\0') {
        return Err("恢复命令包含无效字符。".into());
    }
    if let Some(cwd) = cwd {
        let path = Path::new(cwd);
        if !path.is_absolute() || !path.is_dir() {
            return Err(format!("原工作目录不可用，无法恢复会话：{cwd}"));
        }
    }
    ensure_private(directory)?;
    let file_error = |err: io::Error| format!("无法准备终端启动文件：{err}");
    let mut file = tempfile::Builder::new()
        .prefix(PREFIX)
        .rand_bytes(RANDOM_LEN)
        .suffix(SUFFIX)
        .tempfile_in(directory)
        .map_err(file_error)?;
    let self_path = file.path().to_str().ok_or("终端启动路径不是有效的 UTF-8")?;
    // The interpreter already has the file open. Unlink before running the CLI, even if it fails.
    let mut script = format!(
        "#!/bin/sh\n/bin/rm -f -- {} || exit 1\n",
        shell_quote(self_path)
    );
    if let Some(cwd) = cwd {
        script.push_str(&format!("cd -- {} || exit 1\n", shell_quote(cwd)));
    }
    // Keep the terminal's PATH priority and include common CLI install locations in new GUI instances.
    script.push_str("export PATH=\"${PATH:+$PATH:}/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:$HOME/.local/bin:$HOME/.opencode/bin:$HOME/.bun/bin:$HOME/.npm-global/bin:$HOME/.volta/bin\"\n");
    script.push_str(&format!("exec {command}\n"));
    if script.len() > MAX_SCRIPT_BYTES {
        return Err("恢复命令过长，无法启动终端。".into());
    }
    file.write_all(script.as_bytes()).map_err(file_error)?;
    file.as_file()
        .set_permissions(Permissions::from_mode(0o700))
        .map_err(file_error)?;
    Ok(file.into_temp_path())
}

pub(super) fn remove_expired(directory: &Path, now: SystemTime) {
    if ensure_private(directory).is_err() {
        return;
    }
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let uid = unsafe { libc::geteuid() };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(token) = name
            .to_str()
            .and_then(|n| n.strip_prefix(PREFIX)?.strip_suffix(SUFFIX))
        else {
            continue;
        };
        if token.len() != RANDOM_LEN || !token.bytes().all(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if meta.is_file()
            && meta.uid() == uid
            && meta.mode() & 0o077 == 0
            && meta
                .modified()
                .ok()
                .and_then(|time| now.duration_since(time).ok())
                .is_some_and(|age| age >= EXPIRES_AFTER)
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn private_tempdir() -> tempfile::TempDir {
        tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir()
            .unwrap()
    }

    #[test]
    fn script_executes_in_original_directory_and_is_unlinked_before_cli_runs() {
        let dir = private_tempdir();
        let project = dir.path().join("项目 ' with spaces");
        fs::create_dir(&project).unwrap();
        let argument = "会话 ' $(printf not-expanded)";
        let command = format!("/bin/sh -c 'pwd -P; printf \"%s\\n\" \"$1\"; set -- \"$2\"/resume-*.command; test ! -e \"$1\"' fixture {} {}",
            shell_quote(argument), shell_quote(dir.path().to_str().unwrap()));
        let script = create(dir.path(), &command, project.to_str()).unwrap();
        assert_eq!(fs::metadata(&script).unwrap().mode() & 0o777, 0o700);
        let output = Command::new(&script)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!(
                "{}\n{argument}\n",
                project.canonicalize().unwrap().display()
            )
        );
        assert!(!script.exists());
    }

    #[test]
    fn failed_handoff_and_old_unopened_scripts_are_removed_without_touching_other_files() {
        let dir = private_tempdir();
        let rejected = create(dir.path(), "exit 0", None).unwrap();
        let rejected_path = rejected.to_path_buf();
        drop(rejected);
        assert!(!rejected_path.exists());

        let mut waiting = create(dir.path(), "exit 0", None).unwrap();
        let path = waiting.to_path_buf();
        waiting.disable_cleanup(true);
        drop(waiting);
        let other = dir.path().join("other.command");
        fs::write(&other, "keep").unwrap();
        let link = dir.path().join("resume-123456789012.command");
        std::os::unix::fs::symlink(&other, &link).unwrap();
        remove_expired(dir.path(), SystemTime::now());
        assert!(path.exists());
        remove_expired(
            dir.path(),
            SystemTime::now() + EXPIRES_AFTER + Duration::from_secs(1),
        );
        assert!(!path.exists());
        assert!(link.is_symlink());
        assert_eq!(fs::read_to_string(other).unwrap(), "keep");
    }

    #[test]
    fn missing_cli_does_not_leave_the_command_file() {
        let dir = private_tempdir();
        let script = create(dir.path(), "/nonexistent/asm-test-cli", None).unwrap();
        let output = Command::new(&script).output().unwrap();
        assert!(!output.status.success());
        assert!(!script.exists());
    }

    #[test]
    fn unsafe_directory_missing_project_and_oversized_command_are_rejected() {
        let dir = private_tempdir();
        assert!(create(dir.path(), "exit 0", Some("relative")).is_err());
        assert!(create(dir.path(), &"x".repeat(MAX_SCRIPT_BYTES), None).is_err());
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(dir.path(), &link).unwrap();
        assert!(create(&link, "exit 0", None).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
