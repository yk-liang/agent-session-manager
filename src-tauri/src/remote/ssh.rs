//! 系统 /usr/bin/ssh 调用：协议通道、远端部署、ControlMaster 控制、错误分类与终端命令。
use super::binary::LocalBinaries;
use super::lock;
use asm_core::{shell_quote, SUPPORTED_POSIX_SHELLS};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use sha2::{Digest, Sha256};
use std::fs::{DirBuilder, File};
use std::io::Read;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const SSH_BIN: &str = "/usr/bin/ssh";
/// 屏蔽用户 ~/.ssh/config 中会破坏协议通道或触发本地命令的选项。
const CHANNEL_OPTIONS: [&str; 5] = [
    "RemoteCommand=none",
    "SessionType=default",
    "StdinNull=no",
    "ForkAfterAuthentication=no",
    "PermitLocalCommand=no",
];
/// 主连接的保活探测：网络静默断开时约 45 秒内结束连接，在途请求随之失败而不是一直挂起。
const KEEPALIVE_OPTIONS: [&str; 2] = ["ServerAliveInterval=15", "ServerAliveCountMax=3"];
const BIN_DIR: &str = "bin_dir=\"${XDG_CACHE_HOME:-$HOME/.cache}/com.liangyukun.agent-session-manager/bin\"\n";
const FALLBACK_PATH_EXPORT: &str = "export PATH=\"${PATH:+$PATH:}/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:$HOME/.local/bin:$HOME/.opencode/bin:$HOME/.bun/bin:$HOME/.npm-global/bin:$HOME/.volta/bin\"";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    NeedsLogin,
    Unreachable,
}

#[derive(Debug)]
pub struct ConnectFailure {
    pub kind: FailureKind,
    pub message: String,
}

impl ConnectFailure {
    pub fn unreachable(message: impl Into<String>) -> Self {
        Self {
            kind: FailureKind::Unreachable,
            message: message.into(),
        }
    }
}

/// 停用主机时杀掉正在阻塞主机线程的 ssh（握手、上传），让停止立即生效。
#[derive(Default)]
pub struct CancelHandle(Mutex<Cancel>);

#[derive(Default)]
struct Cancel {
    cancelled: bool,
    pid: Option<u32>,
}

pub struct Tracked<'a>(&'a CancelHandle);

impl Drop for Tracked<'_> {
    fn drop(&mut self) {
        lock(&self.0 .0).pid = None;
    }
}

impl CancelHandle {
    pub fn cancel(&self) {
        let mut state = lock(&self.0);
        state.cancelled = true;
        if let Some(pid) = state.pid {
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        }
    }

    /// 返回的守卫存活期间，取消会杀掉该进程；已取消时立即杀掉。
    pub fn track(&self, child: &mut Child) -> Tracked<'_> {
        let mut state = lock(&self.0);
        if state.cancelled {
            let _ = child.kill();
        } else {
            state.pid = Some(child.id());
        }
        Tracked(self)
    }
}

/// 主机线程依赖的 ssh 操作；测试用本地进程替身。
pub trait Transport: Send + Sync {
    /// 启动远端助手；远端缺少当前版本时输出 `ASM_DEPLOY <uname -sm>` 后退出。
    fn spawn_serve(&self, host: &str) -> Result<Child, ConnectFailure>;
    fn deploy(&self, host: &str, uname: &str, cancel: &CancelHandle) -> Result<(), ConnectFailure>;
    fn check_login(&self, host: &str) -> bool;
    fn close_master(&self, host: &str);
}

pub struct SshTransport {
    resource_dir: Option<PathBuf>,
    binaries: OnceLock<LocalBinaries>,
}

impl SshTransport {
    pub fn new(resource_dir: Option<PathBuf>) -> Self {
        Self {
            resource_dir,
            binaries: OnceLock::new(),
        }
    }

    fn binaries(&self) -> &LocalBinaries {
        self.binaries
            .get_or_init(|| LocalBinaries::discover(self.resource_dir.as_deref()))
    }
}

impl Transport for SshTransport {
    fn spawn_serve(&self, host: &str) -> Result<Child, ConnectFailure> {
        // 先输出换行，让握手行不与没有换行结尾的登录横幅粘在一起。
        let script = format!(
            "u=\"$(uname -sm)\"\n\
             {BIN_DIR}\
             f=\"\"\n\
             case \"$u\" in\n{}esac\n\
             if [ -n \"$f\" ] && [ -f \"$bin_dir/$f\" ] && [ -x \"$bin_dir/$f\" ]; then\n\
               printf '\\n'\n\
               exec \"$bin_dir/$f\" serve\n\
             fi\n\
             printf '\\nASM_DEPLOY %s\\n' \"$u\"\n",
            self.binaries().case_arms(),
        );
        channel(host, &script)?
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| ConnectFailure::unreachable(format!("无法启动 ssh：{error}")))
    }

    fn deploy(&self, host: &str, uname: &str, cancel: &CancelHandle) -> Result<(), ConnectFailure> {
        let local = self.binaries().for_uname(uname).map_err(ConnectFailure::unreachable)?;
        let script = format!(
            "umask 077\n\
             {BIN_DIR}\
             mkdir -p -- \"$bin_dir\" || exit 1\n\
             f=\"$bin_dir/\"{}\n\
             t=\"$(mktemp \"$bin_dir/.upload-XXXXXX\")\" || exit 1\n\
             cat > \"$t\" && [ \"$(sha256sum < \"$t\" | cut -d' ' -f1)\" = {} ] && chmod 700 \"$t\" && mv -f \"$t\" \"$f\" || {{ rm -f -- \"$t\"; echo '远端助手上传或校验失败' >&2; exit 1; }}\n\
             for o in \"$bin_dir\"/asm-remote-*; do [ \"$o\" = \"$f\" ] || rm -f -- \"$o\"; done\n",
            shell_quote(&local.remote_name),
            shell_quote(&local.sha256),
        );
        let mut child = channel(host, &script)?
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| ConnectFailure::unreachable(format!("无法启动上传进程：{error}")))?;
        let _tracked = cancel.track(&mut child);
        let mut stderr = child.stderr.take().unwrap();
        let stderr = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            text
        });
        let mut stdin = child.stdin.take().unwrap();
        let upload = File::open(&local.path).and_then(|mut file| std::io::copy(&mut file, &mut stdin));
        // 关闭 stdin 让远端 cat 结束；本机读取失败时远端校验不通过，不会发布半截文件。
        drop(stdin);
        let status = child
            .wait()
            .map_err(|error| ConnectFailure::unreachable(format!("等待上传进程失败：{error}")))?;
        let stderr = stderr.join().unwrap_or_default();
        if !status.success() {
            return Err(classify_ssh_failure(status.code(), &stderr));
        }
        upload
            .map(drop)
            .map_err(|error| ConnectFailure::unreachable(format!("上传远程助手程序失败：{error}")))
    }

    fn check_login(&self, host: &str) -> bool {
        control_path(host).is_ok_and(|sock| run_mux(&sock, "check", host, Duration::from_secs(5)))
    }

    fn close_master(&self, host: &str) {
        if let Ok(sock) = control_path(host) {
            if sock.exists() {
                run_mux(&sock, "exit", host, Duration::from_secs(3));
            }
        }
    }
}

/// 在终端里交互登录并建立常驻主连接，之后的协议连接复用它而无需再次认证。
pub fn login_command(host: &str) -> Result<String, String> {
    // 显式 BatchMode=no 覆盖用户 config 里的 BatchMode yes。
    Ok(format!(
        "{SSH_BIN} -o BatchMode=no -o RemoteCommand=none -o PermitLocalCommand=no {}-o ControlMaster=yes -o ControlPath={} -o ControlPersist=yes -fN -- {}",
        cli_options(KEEPALIVE_OPTIONS),
        shell_quote(&control_path(host)?.to_string_lossy()),
        shell_quote(host),
    ))
}

/// 在远端登录 shell 中切到会话目录并恢复会话；不支持的 shell 回退到 sh 并补充常见 PATH。
pub fn resume_command(host: &str, remote_command: &str, cwd: Option<&str>) -> String {
    let exec_line = match cwd.filter(|dir| !dir.is_empty()) {
        Some(cwd) => format!("cd -- {} && exec {remote_command}", shell_quote(cwd)),
        None => format!("exec {remote_command}"),
    };
    let inner = format!("{FALLBACK_PATH_EXPORT}\n{exec_line}");
    let script = format!(
        "s=\"${{SHELL:-/bin/sh}}\"\n\
         case \"${{s##*/}}\" in\n\
           {})\n\
             if [ -x \"$s\" ]; then exec \"$s\" -lic {}; fi\n\
             ;;\n\
         esac\n\
         {inner}\n",
        SUPPORTED_POSIX_SHELLS.join("|"),
        shell_quote(&inner),
    );
    // 独立终端连接不走应用的主连接，停用主机或退出应用时不会切断用户会话；
    // 同样屏蔽 RemoteCommand 等选项，否则 OpenSSH 会拒绝再执行命令。
    format!(
        "{SSH_BIN} -t {}-- {} {}",
        cli_options(CHANNEL_OPTIONS),
        shell_quote(host),
        shell_quote(&encode_remote_sh(&script)),
    )
}

fn cli_options(options: impl IntoIterator<Item = &'static str>) -> String {
    options.into_iter().map(|option| format!("-o {option} ")).collect()
}

/// 把 POSIX 脚本编码为 bash、zsh、fish 均按字面解析的单层命令（外层单引号内没有 `'` 与 `\`）。
fn encode_remote_sh(script: &str) -> String {
    format!("sh -c 'eval \"$(printf %s {} | base64 -d)\"'", STANDARD.encode(script))
}

fn control_path(host: &str) -> Result<PathBuf, String> {
    // GUI 应用的 TMPDIR 是每用户私有的短路径，不会超出 socket 路径长度上限。
    let dir = std::env::temp_dir().join("asm-ssh");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|error| format!("无法创建 SSH 控制目录：{error}"))?;
    Ok(dir.join(&format!("{:x}", Sha256::digest(host))[..16]))
}

/// 经 ControlMaster 复用连接执行远端脚本，stdio 即协议或上传通道。
fn channel(host: &str, script: &str) -> Result<Command, ConnectFailure> {
    let control = format!("ControlPath={}", control_path(host).map_err(ConnectFailure::unreachable)?.display());
    let mut command = Command::new(SSH_BIN);
    command.arg("-T");
    for option in ["BatchMode=yes", "ControlMaster=auto", control.as_str(), "ControlPersist=10m", "Compression=yes"]
        .into_iter()
        .chain(KEEPALIVE_OPTIONS)
        .chain(CHANNEL_OPTIONS)
    {
        command.args(["-o", option]);
    }
    command.args(["--", host, &encode_remote_sh(script)]);
    Ok(command)
}

/// `ssh -O check|exit`；控制连接卡住时超时放弃。
fn run_mux(sock: &Path, action: &str, host: &str, timeout: Duration) -> bool {
    let control = format!("ControlPath={}", sock.display());
    let mut command = Command::new(SSH_BIN);
    for option in std::iter::once(control.as_str()).chain(CHANNEL_OPTIONS) {
        command.args(["-o", option]);
    }
    let Ok(mut child) = command
        .args(["-O", action, "--", host])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            return status.success();
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

/// stderr 末尾几行，用于界面展示。
pub fn tail_stderr(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    let joined = lines[lines.len().saturating_sub(6)..].join("\n");
    let excess = joined.chars().count().saturating_sub(600);
    joined.chars().skip(excess).collect()
}

/// ssh 自身失败（退出码 255）且是认证或主机指纹问题时需要用户登录，其余视为无法连接。
pub fn classify_ssh_failure(exit_code: Option<i32>, stderr: &str) -> ConnectFailure {
    let lower = stderr.to_ascii_lowercase();
    let needs_login = exit_code == Some(255)
        && [
            "permission denied",
            "host key verification failed",
            "too many authentication failures",
            "no more authentication methods",
            "authentication failed",
        ]
        .iter()
        .any(|needle| lower.contains(needle));
    let detail = tail_stderr(stderr);
    let message = match exit_code {
        _ if !detail.is_empty() => detail,
        Some(code) => format!("ssh 退出，状态码 {code}"),
        None => "ssh 连接异常中止".into(),
    };
    ConnectFailure {
        kind: if needs_login { FailureKind::NeedsLogin } else { FailureKind::Unreachable },
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn classifies_auth_vs_network_ssh_errors_and_keeps_stderr_tail() {
        for text in [
            "The authenticity of host 's1' can't be established.\nHost key verification failed.\n",
            "user@s1: Permission denied (publickey,password).\n",
            "Received disconnect from 1.2.3.4: Too many authentication failures",
            "No more authentication methods to try.",
        ] {
            let failure = classify_ssh_failure(Some(255), text);
            assert_eq!(failure.kind, FailureKind::NeedsLogin, "{text}");
            assert!(failure.message.ends_with(text.trim().lines().last().unwrap()));
        }
        assert_eq!(classify_ssh_failure(Some(1), "Permission denied").kind, FailureKind::Unreachable);
        let dns = classify_ssh_failure(Some(255), "ssh: Could not resolve hostname bad-host: nodename nor servname provided\n");
        assert_eq!(dns.kind, FailureKind::Unreachable);
        assert!(dns.message.contains("Could not resolve hostname bad-host"));
    }

    #[test]
    fn encoded_script_has_no_quotes_or_backslashes_inside_outer_quotes() {
        let encoded = encode_remote_sh("echo 'O'\\''Brien' $(uname) \\ \"quoted\"");
        let body = encoded.strip_prefix("sh -c '").and_then(|s| s.strip_suffix('\'')).unwrap();
        assert!(!body.contains(['\'', '\\']), "{body}");
    }

    #[test]
    fn resume_command_works_in_bash_zsh_and_fallback_shell_with_special_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let custom_bin = dir.path().join("nvm-bin");
        let project = dir.path().join("项目 ' O'Brien $(echo pwned)");
        for path in [&home, &custom_bin, &project] {
            fs::create_dir_all(path).unwrap();
        }
        let write_script = |path: &Path, body: &str| {
            fs::write(path, body).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        };
        let fake_cli = custom_bin.join("asm-test-cli");
        write_script(&fake_cli, "#!/bin/sh\npwd -P\nprintf '%s\\n' \"$1\"\n");
        let path_line = format!("export PATH={}:$PATH\n", shell_quote(&custom_bin.to_string_lossy()));
        for rc in [".zshrc", ".bash_profile", ".bashrc"] {
            fs::write(home.join(rc), &path_line).unwrap();
        }

        let arg = "arg ' $HOME $(uname)";
        let expected = format!("{}\n{arg}\n", project.canonicalize().unwrap().display());
        let sample = resume_command("s1", "asm-test-cli", project.to_str());
        assert!(sample.starts_with("/usr/bin/ssh -t -o RemoteCommand=none ") && !sample.contains("ControlPath"));

        // 登录 shell 不可用（fish 等）时回退到 sh，此时 rc 中的 PATH 不生效，改用绝对路径。
        for (login_shell, cli) in [
            ("/bin/zsh", "asm-test-cli".to_owned()),
            ("/bin/bash", "asm-test-cli".to_owned()),
            ("/nonexistent/fish", shell_quote(&fake_cli.to_string_lossy())),
        ] {
            let outer = if Path::new(login_shell).is_file() { login_shell } else { "/bin/sh" };
            let fake_ssh = dir.path().join("fake-ssh");
            write_script(&fake_ssh, &format!("#!/bin/sh\nwhile [ \"$1\" != \"--\" ]; do shift; done\nshift 2\nexec {outer} -c \"$1\"\n"));
            let command = resume_command("s1", &format!("{cli} {}", shell_quote(arg)), project.to_str())
                .replacen(SSH_BIN, &fake_ssh.to_string_lossy(), 1);
            let output = Command::new("/bin/sh")
                .args(["-c", &command])
                .env("HOME", &home)
                .env("ZDOTDIR", &home)
                .env("SHELL", login_shell)
                .env("PATH", "/usr/bin:/bin")
                .output()
                .unwrap();
            assert!(output.status.success(), "shell={login_shell} stderr={}", String::from_utf8_lossy(&output.stderr));
            assert_eq!(String::from_utf8(output.stdout).unwrap(), expected, "shell={login_shell}");
        }
    }
}
