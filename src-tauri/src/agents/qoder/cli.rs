use std::io::{Read, Seek};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub(super) fn resume_capabilities(bin: &Path) -> (bool, bool) {
    let help = read_help(bin).unwrap_or_default();
    let option = |name| {
        help.split(|c: char| c.is_whitespace() || ",=[]".contains(c))
            .any(|word| word == name)
    };
    let resume = option("--resume");
    (resume, resume && option("--fork-session"))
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
