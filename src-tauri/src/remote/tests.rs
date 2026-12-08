use super::ssh::{CancelHandle, ConnectFailure, FailureKind, SshTransport, Transport};
use super::{ConnectionState, RemoteHostStatus, RemoteHub, RemoteHubConfig};
use asm_core::pricing::PricingSyncPayload;
use asm_core::EventSink;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

type Events = Arc<Mutex<Vec<(String, Value)>>>;

fn asm_remote_binary() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let status = Command::new(cargo)
            .args(["build", "-p", "asm-core", "--bin", "asm-remote", "--offline", "--locked"])
            .current_dir(manifest_dir)
            .status()
            .expect("failed to build asm-remote");
        assert!(status.success(), "cargo build asm-remote failed");
        std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| manifest_dir.join("target"))
            .join("debug/asm-remote")
    })
}

/// 用本机 asm-remote 进程代替 ssh 通道，远端 HOME 指向临时目录。
#[derive(Default)]
struct LocalServeTransport {
    remote_home: PathBuf,
    needs_deploy: AtomicBool,
    block_deploy: AtomicBool,
    deploys: AtomicUsize,
    master_closes: AtomicUsize,
    failing_spawns: Mutex<VecDeque<ConnectFailure>>,
    login_ready: AtomicBool,
    last_pid: Mutex<Option<u32>>,
}

impl Transport for LocalServeTransport {
    fn spawn_serve(&self, _host: &str) -> Result<Child, ConnectFailure> {
        if let Some(failure) = self.failing_spawns.lock().unwrap().pop_front() {
            return Err(failure);
        }
        let script = if self.needs_deploy.swap(false, Ordering::SeqCst) {
            "printf 'Welcome banner\\nASM_DEPLOY Linux x86_64\\n'"
        } else {
            "printf 'Welcome remote banner\\n'; exec \"$1\" serve"
        };
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", script, "_"])
            .arg(asm_remote_binary())
            .env("HOME", &self.remote_home)
            .env("XDG_DATA_HOME", self.remote_home.join(".local/share"))
            .env("XDG_CACHE_HOME", self.remote_home.join(".cache"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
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
        let child = command.spawn().unwrap();
        *self.last_pid.lock().unwrap() = Some(child.id());
        Ok(child)
    }

    fn deploy(&self, _host: &str, _uname: &str, cancel: &CancelHandle) -> Result<(), ConnectFailure> {
        self.deploys.fetch_add(1, Ordering::SeqCst);
        if self.block_deploy.load(Ordering::SeqCst) {
            let mut child = Command::new("/bin/sleep").arg("30").spawn().unwrap();
            let _tracked = cancel.track(&mut child);
            let _ = child.wait();
            return Err(ConnectFailure::unreachable("部署被中断"));
        }
        Ok(())
    }

    fn check_login(&self, _host: &str) -> bool {
        self.login_ready.load(Ordering::SeqCst)
    }

    fn close_master(&self, _host: &str) {
        self.master_closes.fetch_add(1, Ordering::SeqCst);
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    remote_home: PathBuf,
    transport: Arc<LocalServeTransport>,
    events: Events,
    hub: Arc<RemoteHub>,
}

fn fixture(ssh_config: &str, pricing: impl Fn() -> PricingSyncPayload + Send + Sync + 'static) -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let local_home = temp.path().join("local-home");
    let remote_home = temp.path().join("remote-home");
    fs::create_dir_all(local_home.join(".ssh")).unwrap();
    fs::create_dir_all(&remote_home).unwrap();
    fs::write(local_home.join(".ssh/config"), ssh_config).unwrap();
    let remote_home = remote_home.canonicalize().unwrap();
    let transport = Arc::new(LocalServeTransport {
        remote_home: remote_home.clone(),
        ..Default::default()
    });
    let events = Events::default();
    let hub = RemoteHub::with_config(RemoteHubConfig {
        home_dir: local_home,
        transport: Arc::clone(&transport) as Arc<dyn Transport>,
        emit: collect_events(&events),
        pricing: Arc::new(pricing),
        reconnect_delays: [Duration::from_millis(40); 3],
        login_poll_interval: Duration::from_millis(30),
    });
    Fixture { _temp: temp, remote_home, transport, events, hub }
}

fn collect_events(events: &Events) -> EventSink {
    let events = Arc::clone(events);
    Arc::new(move |name, payload| events.lock().unwrap().push((name.to_owned(), payload)))
}

fn saw_event(events: &Events, name: &str, matches: impl Fn(&Value) -> bool) -> bool {
    events.lock().unwrap().iter().any(|(event, payload)| event == name && matches(payload))
}

fn status(hub: &RemoteHub, host: &str) -> Option<RemoteHostStatus> {
    hub.statuses().into_iter().find(|status| status.host == host)
}

fn wait_until(timeout: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !done() {
        assert!(Instant::now() < deadline, "condition timed out after {timeout:?}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn wait_for_state(hub: &RemoteHub, host: &str, state: ConnectionState) -> RemoteHostStatus {
    wait_until(Duration::from_secs(10), || status(hub, host).is_some_and(|status| status.state == state));
    status(hub, host).unwrap()
}

fn noop() -> Arc<dyn Fn(Value) + Send + Sync> {
    Arc::new(|_| {})
}

fn write_claude_session(project_dir: &Path, session_id: &str, cwd: &Path, input_tokens: u64, output_tokens: u64) {
    fs::create_dir_all(project_dir).unwrap();
    let user = json!({
        "type": "user",
        "uuid": format!("u-{session_id}"),
        "sessionId": session_id,
        "cwd": cwd,
        "timestamp": "2026-11-20T10:00:00.000Z",
        "message": { "role": "user", "content": "通过 RemoteHub 验证远端会话与用量计价" }
    });
    let assistant = json!({
        "type": "assistant",
        "uuid": format!("a-{session_id}"),
        "sessionId": session_id,
        "cwd": cwd,
        "timestamp": "2026-11-20T10:00:02.000Z",
        "message": {
            "id": format!("msg-{session_id}"),
            "role": "assistant",
            "model": "remote-cost-model",
            "content": [{ "type": "text", "text": "远端回复内容" }],
            "usage": { "input_tokens": input_tokens, "output_tokens": output_tokens }
        }
    });
    fs::write(project_dir.join(format!("{session_id}.jsonl")), format!("{user}\n{assistant}\n")).unwrap();
}

fn custom_price(input: f64, output: f64) -> PricingSyncPayload {
    let file = json!({
        "version": 1,
        "prices": {
            "remote-cost-model": {
                "model": "remote-cost-model",
                "currency": "USD",
                "input": input,
                "output": output,
                "updatedAt": 1763632800000i64
            }
        }
    });
    PricingSyncPayload {
        custom_prices: Some(file.to_string()),
        ..Default::default()
    }
}

#[test]
fn remote_hub_routes_calls_forwards_events_syncs_pricing_and_reconnects() {
    let pricing = Arc::new(Mutex::new(custom_price(10.0, 20.0)));
    let current_pricing = Arc::clone(&pricing);
    let Fixture { _temp, remote_home, transport, events, hub } = fixture(
        "Host dev-box\n  HostName 10.0.0.10\nHost other-box\n  HostName 10.0.0.11\n",
        move || current_pricing.lock().unwrap().clone(),
    );
    let workspace = remote_home.join("work/remote-repo");
    fs::create_dir_all(&workspace).unwrap();
    let claude_project = remote_home.join(".claude/projects/-remote-repo");
    write_claude_session(&claude_project, "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", &workspace, 1_000_000, 500_000);

    assert_eq!(hub.ssh_hosts().unwrap(), ["dev-box", "other-box"]);
    hub.connect("missing-box");
    wait_for_state(&hub, "missing-box", ConnectionState::Unreachable);

    // 首次连接先部署再握手；重复 connect 不会再启动一次。
    transport.needs_deploy.store(true, Ordering::SeqCst);
    hub.connect("dev-box");
    hub.connect("dev-box");
    let first = wait_for_state(&hub, "dev-box", ConnectionState::Connected);
    assert_eq!(transport.deploys.load(Ordering::SeqCst), 1);
    assert!(saw_event(&events, "remote-host-status", |p| p["host"] == "dev-box" && p["phase"] == "deploying"));

    // 调用按主机路由，进度回调逐项转发，远端事件包装为 `{ host, payload }`。
    let catalog = hub
        .call("dev-box", "catalog", json!({ "agent": "claude", "includeEmpty": false, "generation": 1 }), noop())
        .unwrap();
    let project_dir = catalog["sessions"][0]["projectDir"].clone();
    let progress = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&progress);
    let deletion = hub
        .call(
            "dev-box",
            "delete_sessions",
            json!({
                "agent": "claude",
                "sessions": [
                    { "projectDir": project_dir, "sessionId": "missing-a" },
                    { "projectDir": project_dir, "sessionId": "missing-b" }
                ]
            }),
            Arc::new(move |value| seen.lock().unwrap().push(value)),
        )
        .unwrap();
    assert_eq!(*progress.lock().unwrap(), [json!(1), json!(2)]);
    assert_eq!(deletion["failures"].as_array().unwrap().len(), 2);

    hub.call("dev-box", "watch_sessions", json!({ "agent": "claude", "generation": 1 }), noop())
        .unwrap();
    write_claude_session(&claude_project, "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb", &workspace, 0, 0);
    wait_until(Duration::from_secs(10), || {
        saw_event(&events, "session-files-changed", |p| p["host"] == "dev-box" && p["payload"]["agent"] == "claude")
    });

    // 远端按同步来的本机价格计费；价格变化后推送新价格并发出带主机的价格事件。
    let generation = AtomicU64::new(1);
    let summary = || {
        hub.call(
            "dev-box",
            "read_usage_summary",
            json!({ "query": {}, "generation": generation.fetch_add(1, Ordering::SeqCst) }),
            noop(),
        )
        .unwrap()
    };
    let cost = |summary: &Value| -> f64 {
        summary["rows"].as_array().unwrap().iter().filter_map(|row| row["costUsd"].as_f64()).sum()
    };
    wait_until(Duration::from_secs(10), || summary()["syncedAgents"].as_array().unwrap().contains(&json!("claude")));
    let before = summary();
    assert!((cost(&before) - 20.0).abs() < 1e-6, "{before}");

    events.lock().unwrap().clear();
    *pricing.lock().unwrap() = custom_price(30.0, 40.0);
    hub.notify_pricing_changed();
    wait_until(Duration::from_secs(10), || saw_event(&events, "usage-pricing-updated", |p| p["host"] == "dev-box"));
    let after = summary();
    assert!((cost(&after) - 50.0).abs() < 1e-6, "{after}");
    assert!(after["pricingRevision"].as_u64() > before["pricingRevision"].as_u64());

    // 远端进程意外退出后自动重连（首次重试失败），价格摘要一致时不再推送价格。
    events.lock().unwrap().clear();
    transport.failing_spawns.lock().unwrap().push_back(ConnectFailure::unreachable("模拟短暂网络中断"));
    let pid = transport.last_pid.lock().unwrap().unwrap();
    unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    wait_until(Duration::from_secs(10), || {
        status(&hub, "dev-box").is_some_and(|status| {
            status.state == ConnectionState::Connected && status.connection_id > first.connection_id
        })
    });
    assert!(saw_event(&events, "remote-host-status", |p| p["reconnecting"] == true));
    assert!(!saw_event(&events, "usage-pricing-updated", |_| true), "价格摘要一致时重连不应再次推送");

    // 停用主机：断开连接、关闭 ControlMaster 并移除主机线程。
    hub.disconnect("dev-box");
    assert_eq!(transport.master_closes.load(Ordering::SeqCst), 1);
    assert!(status(&hub, "dev-box").is_none());
    assert!(hub.call("dev-box", "list_agents", json!({}), noop()).is_err());
    hub.shutdown();
}

#[test]
fn remote_hub_login_wait_cancel_and_disconnect_interrupts_deploy() {
    let Fixture { _temp, transport, hub, .. } = fixture("Host auth-box\n  HostName 10.0.0.20\n", PricingSyncPayload::default);
    transport.failing_spawns.lock().unwrap().push_back(ConnectFailure {
        kind: FailureKind::NeedsLogin,
        message: "Permission denied (publickey,password).".into(),
    });

    // 认证失败 → 等待登录 → 取消后回到需要登录并保留原因。
    hub.connect("auth-box");
    wait_for_state(&hub, "auth-box", ConnectionState::NeedsLogin);
    hub.wait_login("auth-box");
    wait_for_state(&hub, "auth-box", ConnectionState::WaitingLogin);
    hub.cancel_login("auth-box");
    let cancelled = wait_for_state(&hub, "auth-box", ConnectionState::NeedsLogin);
    assert!(cancelled.error.unwrap().contains("Permission denied"));

    // 终端里登录完成后自动连上。
    hub.wait_login("auth-box");
    transport.login_ready.store(true, Ordering::SeqCst);
    wait_for_state(&hub, "auth-box", ConnectionState::Connected);

    // 部署阻塞时停用主机，应立刻中断部署并移除主机线程。
    hub.disconnect("auth-box");
    transport.needs_deploy.store(true, Ordering::SeqCst);
    transport.block_deploy.store(true, Ordering::SeqCst);
    hub.connect("auth-box");
    wait_until(Duration::from_secs(5), || transport.deploys.load(Ordering::SeqCst) == 1);
    let started = Instant::now();
    hub.disconnect("auth-box");
    assert!(started.elapsed() < Duration::from_secs(3), "停用必须立刻中断阻塞中的部署");
    assert!(status(&hub, "auth-box").is_none());
    hub.shutdown();
}

/// 真实 SSH 主机验收（默认跳过）：设置 ASM_REMOTE_LIVE_HOSTS=h1,h2 后依次首连（必要时部署）、
/// 复连不重新上传、读取各 Agent 会话目录，并在关闭 ControlMaster 后自动重连。只读，不改动远端会话。
#[test]
fn remote_live_ssh_hosts_if_requested() {
    let Ok(hosts) = std::env::var("ASM_REMOTE_LIVE_HOSTS") else {
        return;
    };
    let events = Events::default();
    let hub = RemoteHub::new(None, collect_events(&events)).unwrap();
    let connected = |host: &str, after: Option<u64>, timeout: Duration| {
        wait_until(timeout, || {
            status(&hub, host).is_some_and(|status| {
                status.state == ConnectionState::Connected && status.connection_id > after
            })
        });
        status(&hub, host).unwrap().connection_id
    };
    for host in hosts.split(',').map(str::trim).filter(|host| !host.is_empty()) {
        hub.connect(host);
        connected(host, None, Duration::from_secs(150));
        hub.disconnect(host);
        events.lock().unwrap().clear();
        hub.connect(host);
        let id = connected(host, None, Duration::from_secs(30));
        assert!(
            !saw_event(&events, "remote-host-status", |p| p["host"] == host && p["phase"] == "deploying"),
            "{host}: 二次连接不应重新上传远端助手"
        );

        let agents = hub.call(host, "list_agents", json!({}), noop()).unwrap();
        for agent in agents.as_array().unwrap().iter().filter(|agent| agent["installed"] == true) {
            let catalog = hub
                .call(host, "catalog", json!({ "agent": agent["id"], "includeEmpty": false, "generation": 1 }), noop())
                .unwrap();
            println!("{host} {}: {} sessions", agent["id"], catalog["sessions"].as_array().map_or(0, Vec::len));
        }

        SshTransport::new(None).close_master(host);
        connected(host, id, Duration::from_secs(30));
        hub.call(host, "list_agents", json!({}), noop()).unwrap();
    }
    hub.shutdown();
}
