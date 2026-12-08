use asm_core::protocol::{Handshake, Request, ServerMessage, PROTOCOL_VERSION};
use asm_core::{Backend, SUPPORTED_POSIX_SHELLS};
use serde::Serialize;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, BufRead, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::io::FromRawFd;
use std::os::unix::process::CommandExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

const ENV_CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);
const ENV_BEGIN: &[u8] = b"__ASM_ENV_BEGIN__";
const ENV_END: &[u8] = b"__ASM_ENV_END__";

fn main() {
    if std::env::args().skip(1).ne(["serve"]) {
        eprintln!("用法：asm-remote serve");
        std::process::exit(2);
    }
    if let Err(error) = serve() {
        eprintln!("asm-remote：无法初始化协议输出：{error}");
        std::process::exit(1);
    }
}

fn serve() -> io::Result<()> {
    apply_login_shell_env();
    let writer = Arc::new(Writer(Mutex::new(protocol_stdout()?)));
    asm_core::pricing::init_remote();
    writer.send(&Handshake {
        asm: PROTOCOL_VERSION,
        pricing_digest: asm_core::pricing::synced_digest(),
    });

    std::thread::spawn(|| {
        if asm_core::recover_pending_config_transactions().is_err() {
            eprintln!("Configuration recovery failed; open the configuration workspace to inspect the conflict");
        }
    });

    let events = Arc::clone(&writer);
    let backend = Arc::new(Backend::new(Arc::new(move |event, payload| {
        events.send(&ServerMessage::Event {
            event: event.to_owned(),
            payload,
        });
    })));

    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(request) = serde_json::from_str::<Request>(&line) else {
            continue;
        };
        // 通知（如前后台切换）按到达顺序直接处理；请求各开线程并发执行。
        let Some(id) = request.id else {
            let _ = backend.handle(&request.method, request.params, &|_| {});
            continue;
        };
        let (backend, writer) = (Arc::clone(&backend), Arc::clone(&writer));
        std::thread::spawn(move || {
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                backend.handle(&request.method, request.params, &|progress| {
                    writer.send(&ServerMessage::Progress { id, progress });
                })
            }));
            writer.send(&match outcome {
                Ok(Ok(result)) => ServerMessage::ResponseResult { id, result },
                Ok(Err(error)) => ServerMessage::ResponseError { id, error },
                Err(_) => ServerMessage::ResponseError {
                    id,
                    error: "远端后端执行时发生内部异常".into(),
                },
            });
        });
    }

    backend.stop();
    Ok(())
}

struct Writer(Mutex<File>);

impl Writer {
    fn send(&self, message: &impl Serialize) {
        let Ok(mut line) = serde_json::to_vec(message) else {
            return;
        };
        line.push(b'\n');
        // 写失败说明连接已断开，读循环随后会收到 EOF。
        let _ = self.0.lock().unwrap_or_else(|e| e.into_inner()).write_all(&line);
    }
}

/// 协议独占一份 stdout 副本；原 stdout 改指向 stderr，防止依赖库或子进程的输出混入协议流。
fn protocol_stdout() -> io::Result<File> {
    unsafe {
        let fd = libc::fcntl(libc::STDOUT_FILENO, libc::F_DUPFD_CLOEXEC, 0);
        if fd < 0 || libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO) < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(File::from_raw_fd(fd))
    }
}

/// ssh 启动的是非登录 shell：先读取登录 shell 的环境（nvm 的 PATH、CODEX_HOME 等），读取失败则沿用原环境。
fn apply_login_shell_env() {
    let Some(shell) = std::env::var_os("SHELL") else {
        return;
    };
    for (key, value) in capture_shell_env(Path::new(&shell), ENV_CAPTURE_TIMEOUT).unwrap_or_default() {
        std::env::set_var(key, value);
    }
}

/// 读到结束标记即止；启动脚本卡住时超时并杀掉整个进程组。
fn capture_shell_env(shell: &Path, timeout: Duration) -> Option<Vec<(OsString, OsString)>> {
    let name = shell.file_name()?.to_str()?;
    if !SUPPORTED_POSIX_SHELLS.contains(&name) {
        return None;
    }
    let mut child = Command::new(shell)
        .args(["-lic", "printf '__ASM_ENV_BEGIN__' && command env -0 && printf '__ASM_ENV_END__'"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut output = Vec::new();
        let mut chunk = [0u8; 8192];
        while let Ok(n @ 1..) = stdout.read(&mut chunk) {
            output.extend_from_slice(&chunk[..n]);
            if find_marker(&output, ENV_END).is_some() {
                break;
            }
        }
        let _ = tx.send(output);
    });
    let output = rx.recv_timeout(timeout);
    if output.is_err() {
        unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
    }
    std::thread::spawn(move || child.wait());
    parse_captured_env(&output.ok()?)
}

fn find_marker(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn parse_captured_env(output: &[u8]) -> Option<Vec<(OsString, OsString)>> {
    let begin = find_marker(output, ENV_BEGIN)? + ENV_BEGIN.len();
    let rest = &output[begin..];
    let end = find_marker(rest, ENV_END)?;
    let vars = rest[..end]
        .split(|&b| b == 0)
        .filter_map(|entry| {
            let eq = entry.iter().position(|&b| b == b'=')?;
            let key = &entry[..eq];
            (!key.is_empty() && !matches!(key, b"PWD" | b"OLDPWD" | b"SHLVL" | b"_")).then(|| {
                (
                    OsStr::from_bytes(key).to_os_string(),
                    OsStr::from_bytes(&entry[eq + 1..]).to_os_string(),
                )
            })
        })
        .collect();
    Some(vars)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;

    #[test]
    fn captures_login_shell_env_ignoring_rc_noise_and_respecting_timeout_and_shell_list() {
        let dir = tempfile::tempdir().unwrap();
        let fake_bash = dir.path().join("bash");
        fs::write(
            &fake_bash,
            "#!/bin/sh\n\
             printf 'noisy welcome banner\\n'\n\
             export CODEX_HOME='/opt/custom-codex'\n\
             export ASM_TEST_MULTILINE='line1\nline2'\n\
             export SHLVL='9'\n\
             eval \"$2\"\n\
             printf 'trailing exit noise\\n'\n",
        )
        .unwrap();
        fs::set_permissions(&fake_bash, fs::Permissions::from_mode(0o700)).unwrap();

        let captured: HashMap<OsString, OsString> = capture_shell_env(&fake_bash, Duration::from_secs(2))
            .expect("should parse env between markers")
            .into_iter()
            .collect();
        assert_eq!(captured[OsStr::new("CODEX_HOME")], "/opt/custom-codex");
        assert_eq!(captured[OsStr::new("ASM_TEST_MULTILINE")], "line1\nline2");
        assert!(!captured.contains_key(OsStr::new("SHLVL")));

        let slow_sh = dir.path().join("slow/sh");
        fs::create_dir_all(slow_sh.parent().unwrap()).unwrap();
        fs::write(&slow_sh, "#!/bin/sh\nsleep 10\n").unwrap();
        fs::set_permissions(&slow_sh, fs::Permissions::from_mode(0o700)).unwrap();
        let started = Instant::now();
        assert!(capture_shell_env(&slow_sh, Duration::from_millis(150)).is_none());
        assert!(started.elapsed() < Duration::from_secs(2));

        assert!(capture_shell_env(Path::new("/usr/bin/fish"), Duration::from_secs(1)).is_none());
    }
}
