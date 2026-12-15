use asm_core::protocol::{Handshake, Request, ServerMessage, PROTOCOL_VERSION};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);

struct RemoteClient {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    buffered: Vec<ServerMessage>,
    next_id: u64,
}

impl RemoteClient {
    fn spawn(home: &Path) -> (Self, Handshake) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_asm-remote"));
        command
            .arg("serve")
            .env("HOME", home)
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for var in [
            "ZDOTDIR",
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
            "CODEX_SQLITE_HOME",
            "PI_CODING_AGENT_DIR",
            "OPENCODE_DATA_DIR",
            "ANTIGRAVITY_DATA_DIR",
        ] {
            command.env_remove(var);
        }
        let mut child = command.spawn().expect("failed to spawn asm-remote serve");
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = tx.send(line);
            }
        });
        let first = lines.recv_timeout(TIMEOUT).expect("did not receive handshake line");
        let handshake = serde_json::from_str(&first)
            .unwrap_or_else(|e| panic!("invalid handshake line `{first}`: {e}"));
        let client = Self { child, stdin, lines, buffered: Vec::new(), next_id: 0 };
        (client, handshake)
    }

    fn write(&mut self, id: Option<u64>, method: &str, params: Value) {
        let request = Request { id, method: method.into(), params };
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{}", serde_json::to_string(&request).unwrap()).unwrap();
    }

    fn send(&mut self, method: &str, params: Value) -> u64 {
        self.next_id += 1;
        self.write(Some(self.next_id), method, params);
        self.next_id
    }

    /// 取出第一条满足条件的消息，其余消息留待后续断言。
    fn take(&mut self, wanted: impl Fn(&ServerMessage) -> bool) -> ServerMessage {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(pos) = self.buffered.iter().position(&wanted) {
                return self.buffered.remove(pos);
            }
            let line = self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("timed out waiting for server message");
            let message = serde_json::from_str(&line)
                .unwrap_or_else(|e| panic!("non-protocol stdout line `{line}`: {e}"));
            self.buffered.push(message);
        }
    }

    fn response(&mut self, id: u64) -> Result<Value, String> {
        match self.take(|message| match message {
            ServerMessage::ResponseResult { id: got, .. } | ServerMessage::ResponseError { id: got, .. } => *got == id,
            _ => false,
        }) {
            ServerMessage::ResponseResult { result, .. } => Ok(result),
            ServerMessage::ResponseError { error, .. } => Err(error),
            _ => unreachable!(),
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.send(method, params);
        self.response(id)
    }

    /// 进度先于响应到达，收到响应后即为该请求的全部进度。
    fn progress(&self, request: u64) -> Vec<Value> {
        self.buffered
            .iter()
            .filter_map(|message| match message {
                ServerMessage::Progress { id, progress } if *id == request => Some(progress.clone()),
                _ => None,
            })
            .collect()
    }

    fn close_and_wait(mut self) -> std::process::ExitStatus {
        self.stdin.take();
        let deadline = Instant::now() + TIMEOUT;
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "asm-remote serve did not exit after stdin closed");
            std::thread::sleep(Duration::from_millis(20));
        };
        for line in self.lines.try_iter() {
            serde_json::from_str::<ServerMessage>(&line)
                .unwrap_or_else(|e| panic!("trailing non-protocol stdout line `{line}`: {e}"));
        }
        status
    }
}

impl Drop for RemoteClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn remote_serve_handles_concurrent_requests_progress_cancellation_and_eof() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let workspace = home.join("work/demo-project");
    let project = home.join(".claude/projects/-demo-project");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&project).unwrap();
    let session_id = "11111111-1111-4111-8111-111111111111";
    let user = json!({
        "type": "user",
        "uuid": "u-1",
        "sessionId": session_id,
        "cwd": workspace,
        "timestamp": "2026-11-20T10:00:00.000Z",
        "message": { "role": "user", "content": "请总结当前远程协议设计" }
    });
    let assistant = json!({
        "type": "assistant",
        "uuid": "a-1",
        "sessionId": session_id,
        "cwd": workspace,
        "timestamp": "2026-11-20T10:00:02.000Z",
        "message": { "id": "msg-1", "role": "assistant", "model": "claude-sonnet-4-5", "content": [{ "type": "text", "text": "已验证。" }] }
    });
    fs::write(project.join(format!("{session_id}.jsonl")), format!("{user}\n{assistant}\n")).unwrap();

    let (mut client, handshake) = RemoteClient::spawn(&home);
    assert_eq!(handshake.asm, PROTOCOL_VERSION);

    // 并发请求按 id 各自回包。
    let catalog_id = client.send("catalog", json!({ "agent": "claude", "includeEmpty": false, "generation": 1 }));
    let count_id = client.send("count_sessions", json!({ "agent": "claude", "includeEmpty": false, "includeArchived": false }));
    assert_eq!(client.response(count_id).unwrap(), json!(1));
    let catalog = client.response(catalog_id).unwrap();
    let project_dir = catalog["sessions"][0]["projectDir"].as_str().unwrap().to_owned();

    let detail = client
        .call("read_session", json!({ "agent": "claude", "projectDir": project_dir, "sessionId": session_id, "view": true }))
        .unwrap();
    assert!(detail.to_string().contains("远程协议设计"));

    // 搜索命中先作为预览推送，响应仍包含完整结果。
    let search_id = client.send(
        "search_conversations",
        json!({
            "agent": "claude",
            "targets": [{ "projectDir": project_dir, "sessionId": session_id }],
            "query": "远程协议",
            "generation": 1
        }),
    );
    let found = client.response(search_id).unwrap();
    assert_eq!(found["hits"][0]["eventId"], "u-1");
    assert_eq!(client.progress(search_id), [found["hits"].clone()]);

    // 删除两个不存在的会话（不触碰系统废纸篓），进度先于响应逐项回传。
    let delete_id = client.send(
        "delete_sessions",
        json!({
            "agent": "claude",
            "sessions": [
                { "projectDir": project_dir, "sessionId": "missing-session-1" },
                { "projectDir": project_dir, "sessionId": "missing-session-2" }
            ]
        }),
    );
    assert_eq!(client.response(delete_id).unwrap()["failures"].as_array().unwrap().len(), 2);
    assert_eq!(client.progress(delete_id), [json!(1), json!(2)]);

    // 取消按代号生效，与到达顺序无关：较新的取消让较旧的目录请求直接返回取消错误。
    client.call("cancel_catalog", json!({ "generation": 200 })).unwrap();
    let stale = client.call("catalog", json!({ "agent": "claude", "includeEmpty": false, "generation": 100 }));
    assert_eq!(stale.unwrap_err(), "目录更新已取消");

    client.write(None, "set_foreground", json!({ "foreground": true }));
    assert!(client.call("unknown_method", json!({})).unwrap_err().contains("未知方法"));

    let status = client.close_and_wait();
    assert!(status.success(), "unexpected exit status: {status}");
}
