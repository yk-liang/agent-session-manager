//! 单个远端 `asm-remote serve` 进程的 JSON-lines 通道：握手、并发请求与事件转发。
use super::lock;
use super::ssh::{classify_ssh_failure, tail_stderr, CancelHandle, ConnectFailure};
use asm_core::protocol::{Handshake, Request, ServerMessage, PROTOCOL_VERSION};
use asm_core::EventSink;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const DISCONNECTED: &str = "远程连接已断开";
const STDERR_TAIL_BYTES: usize = 16 * 1024;

pub type ProgressCallback = Arc<dyn Fn(Value) + Send + Sync>;

pub enum Started {
    Connected {
        conn: Arc<ActiveConnection>,
        pricing_digest: Option<String>,
    },
    /// 远端没有当前版本的助手程序，附带远端的 `uname -sm`。
    NeedsDeploy(String),
}

struct PendingRequest {
    reply: mpsc::Sender<Result<Value, String>>,
    progress: ProgressCallback,
}

pub struct ActiveConnection {
    pub id: u64,
    child: Mutex<Child>,
    stdin: Mutex<Option<ChildStdin>>,
    pending: Mutex<HashMap<u64, PendingRequest>>,
    next_request_id: AtomicU64,
    closed: AtomicBool,
}

impl ActiveConnection {
    /// 等待握手；连接建立后由读线程分发响应与事件，远端退出时调用 `on_lost`。
    pub fn start(
        id: u64,
        host: &str,
        mut child: Child,
        cancel: &CancelHandle,
        emit: EventSink,
        on_lost: impl FnOnce() + Send + 'static,
    ) -> Result<Started, ConnectFailure> {
        let _tracked = cancel.track(&mut child);
        let stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        // 握手失败时用 stderr 末尾判断原因；连接建立后继续读空，避免远端写满管道。
        let stderr_tail = Arc::new(Mutex::new(String::new()));
        let tail = Arc::clone(&stderr_tail);
        let stderr_reader = std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            while let Ok(n @ 1..) = stderr.read(&mut chunk) {
                let mut tail = lock(&tail);
                tail.push_str(&String::from_utf8_lossy(&chunk[..n]));
                if tail.len() > STDERR_TAIL_BYTES {
                    let cut = tail.ceil_char_boundary(tail.len() - STDERR_TAIL_BYTES);
                    tail.drain(..cut);
                }
            }
        });
        let (line_tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if line_tx.send(line).is_err() {
                    break;
                }
            }
        });

        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        let pricing_digest = loop {
            match lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(line) => {
                    if let Some(uname) = line.strip_prefix("ASM_DEPLOY ") {
                        kill(&mut child);
                        return Ok(Started::NeedsDeploy(uname.trim().to_owned()));
                    }
                    // 远端 shell 可能先输出横幅，只认带协议号的握手行。
                    if let Ok(Handshake { asm: PROTOCOL_VERSION, pricing_digest }) = serde_json::from_str(&line) {
                        break pricing_digest;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    kill(&mut child);
                    let tail = tail_stderr(&lock(&stderr_tail));
                    let message = format!("等待远端助手握手超时（15 秒）\n{tail}");
                    return Err(ConnectFailure::unreachable(message.trim_end()));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    let code = child.wait().ok().and_then(|status| status.code());
                    let _ = stderr_reader.join();
                    return Err(classify_ssh_failure(code, &lock(&stderr_tail)));
                }
            }
        };

        let conn = Arc::new(Self {
            id,
            stdin: Mutex::new(child.stdin.take()),
            child: Mutex::new(child),
            pending: Mutex::new(HashMap::new()),
            next_request_id: AtomicU64::new(0),
            closed: AtomicBool::new(false),
        });
        let reader = Arc::clone(&conn);
        let host = host.to_owned();
        std::thread::spawn(move || {
            for line in lines {
                match serde_json::from_str(&line) {
                    Ok(ServerMessage::ResponseResult { id, result }) => reader.resolve(id, Ok(result)),
                    Ok(ServerMessage::ResponseError { id, error }) => reader.resolve(id, Err(error)),
                    Ok(ServerMessage::Progress { id, progress }) => reader.report_progress(id, progress),
                    // 远端事件包装为 `{ host, payload }`，前端据此与本机事件区分。
                    Ok(ServerMessage::Event { event, payload }) => {
                        emit(&event, json!({ "host": host, "payload": payload }));
                    }
                    Err(_) => {}
                }
            }
            reader.close();
            on_lost();
        });
        Ok(Started::Connected { conn, pricing_digest })
    }

    pub fn call(&self, method: &str, params: Value, progress: ProgressCallback) -> Result<Value, String> {
        let id = self.next_request_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (reply, response) = mpsc::channel();
        {
            // 与 close() 清空在途请求互斥：要么登记后随关闭一起失败，要么在这里直接失败。
            let mut pending = lock(&self.pending);
            if self.closed.load(Ordering::SeqCst) {
                return Err(DISCONNECTED.into());
            }
            pending.insert(id, PendingRequest { reply, progress });
        }
        self.send(&Request { id: Some(id), method: method.to_owned(), params });
        response.recv().unwrap_or_else(|_| Err(DISCONNECTED.into()))
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.send(&Request { id: None, method: method.to_owned(), params });
    }

    fn send(&self, request: &Request) {
        let mut line = serde_json::to_vec(request).unwrap_or_default();
        line.push(b'\n');
        let failed = lock(&self.stdin)
            .as_mut()
            .is_some_and(|stdin| stdin.write_all(&line).is_err());
        // 远端已不再读取：关闭后读线程收到 EOF 并上报断线。
        if failed {
            self.close();
        }
    }

    /// 结束远端进程，在途请求立即失败；可重复调用。
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        kill(&mut lock(&self.child));
        lock(&self.stdin).take();
        for (_, request) in std::mem::take(&mut *lock(&self.pending)) {
            let _ = request.reply.send(Err(DISCONNECTED.into()));
        }
    }

    fn resolve(&self, id: u64, outcome: Result<Value, String>) {
        if let Some(request) = lock(&self.pending).remove(&id) {
            let _ = request.reply.send(outcome);
        }
    }

    fn report_progress(&self, id: u64, value: Value) {
        let progress = lock(&self.pending).get(&id).map(|request| Arc::clone(&request.progress));
        if let Some(progress) = progress {
            progress(value);
        }
    }
}

fn kill(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn write_failure_fails_the_call_and_reports_lost_connection() {
        let handshake = serde_json::to_string(&Handshake { asm: PROTOCOL_VERSION, pricing_digest: None }).unwrap();
        // 先关闭 stdin 再输出握手，之后的请求必然写失败。
        let child = Command::new("/bin/sh")
            .args(["-c", "exec 0<&-; printf '%s\\n' \"$1\"; exec sleep 60", "sh", &handshake])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (lost_tx, lost) = mpsc::channel();
        let Ok(Started::Connected { conn, .. }) = ActiveConnection::start(
            3,
            "epipe-box",
            child,
            &CancelHandle::default(),
            Arc::new(|_, _| {}),
            move || lost_tx.send(()).unwrap(),
        ) else {
            panic!("expected handshake");
        };
        assert_eq!(conn.call("list_agents", json!({}), Arc::new(|_| {})).unwrap_err(), DISCONNECTED);
        lost.recv_timeout(Duration::from_secs(2)).expect("lost connection must be reported");
    }
}
