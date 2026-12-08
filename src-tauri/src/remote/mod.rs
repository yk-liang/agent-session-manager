//! 远程主机管理器（RemoteHub）：每台主机一个线程，串行处理连接、部署、登录等待、重连与价格同步。
mod binary;
mod connection;
pub mod ssh;
mod ssh_config;
#[cfg(test)]
mod tests;

use asm_core::pricing::PricingSyncPayload;
use asm_core::EventSink;
use connection::{ActiveConnection, ProgressCallback, Started};
use serde::Serialize;
use serde_json::{json, Value};
use ssh::{CancelHandle, ConnectFailure, FailureKind, SshTransport, Transport};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const LOGIN_POLL_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const STOP_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionState {
    Idle,
    Connecting,
    Connected,
    WaitingLogin,
    NeedsLogin,
    Unreachable,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteHostStatus {
    pub host: String,
    pub state: ConnectionState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub reconnecting: bool,
    /// 每次连上都会换新，前端据此在重连后重新加载数据。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<u64>,
}

impl RemoteHostStatus {
    fn new(host: &str, state: ConnectionState) -> Self {
        Self {
            host: host.to_owned(),
            state,
            phase: None,
            error: None,
            reconnecting: false,
            connection_id: None,
        }
    }
}

pub(crate) struct RemoteHubConfig {
    /// 读取其中的 `.ssh/config`。
    pub home_dir: PathBuf,
    pub transport: Arc<dyn Transport>,
    pub emit: EventSink,
    /// 需要同步给远端的本机价格。
    pub pricing: Arc<dyn Fn() -> PricingSyncPayload + Send + Sync>,
    pub reconnect_delays: [Duration; 3],
    pub login_poll_interval: Duration,
}

pub struct RemoteHub {
    shared: Arc<Shared>,
    actors: Mutex<HashMap<String, HostHandle>>,
}

impl RemoteHub {
    pub fn new(resource_dir: Option<PathBuf>, emit: EventSink) -> Result<Arc<Self>, String> {
        Ok(Self::with_config(RemoteHubConfig {
            home_dir: dirs::home_dir().ok_or("无法定位用户主目录")?,
            transport: Arc::new(SshTransport::new(resource_dir)),
            emit,
            pricing: Arc::new(asm_core::pricing::export_sync_payload),
            reconnect_delays: [Duration::from_secs(1), Duration::from_secs(3), Duration::from_secs(10)],
            login_poll_interval: Duration::from_secs(1),
        }))
    }

    pub(crate) fn with_config(config: RemoteHubConfig) -> Arc<Self> {
        Arc::new(Self {
            shared: Arc::new(Shared {
                config,
                foreground: AtomicBool::new(true),
                next_conn_id: AtomicU64::new(0),
            }),
            actors: Mutex::new(HashMap::new()),
        })
    }

    pub fn ssh_hosts(&self) -> Result<Vec<String>, String> {
        self.shared.ssh_hosts()
    }

    pub fn statuses(&self) -> Vec<RemoteHostStatus> {
        lock(&self.actors).values().map(|handle| lock(&handle.snapshot).status.clone()).collect()
    }

    pub fn connect(&self, host: &str) {
        self.send(host, ActorCmd::Connect);
    }

    pub fn wait_login(&self, host: &str) {
        self.send(host, ActorCmd::WaitLogin);
    }

    pub fn cancel_login(&self, host: &str) {
        if let Some(handle) = lock(&self.actors).get(host) {
            let _ = handle.tx.send(ActorCmd::CancelLogin);
        }
    }

    pub fn disconnect(&self, host: &str) {
        let handle = lock(&self.actors).remove(host);
        match handle {
            Some(handle) => stop_actors(vec![handle]),
            // 没有主机线程时仍可能留有上次登录建立的常驻主连接。
            None => self.shared.config.transport.close_master(host),
        }
    }

    pub fn shutdown(&self) {
        let handles = lock(&self.actors).drain().map(|(_, handle)| handle).collect();
        stop_actors(handles);
    }

    pub fn call(
        &self,
        host: &str,
        method: &str,
        params: Value,
        progress: ProgressCallback,
    ) -> Result<Value, String> {
        let conn = {
            let actors = lock(&self.actors);
            let snapshot = actors.get(host).map(|handle| lock(&handle.snapshot));
            let conn = snapshot.as_ref().and_then(|snapshot| snapshot.conn.clone());
            conn.ok_or_else(|| match snapshot.and_then(|snapshot| snapshot.status.error.clone()) {
                Some(error) => format!("远程主机 {host} 未连接：{error}"),
                None => format!("远程主机 {host} 未连接"),
            })?
        };
        conn.call(method, params, progress)
    }

    pub fn notify_pricing_changed(&self) {
        self.broadcast(|| ActorCmd::PricingChanged);
    }

    pub fn set_foreground(&self, foreground: bool) {
        self.shared.foreground.store(foreground, Ordering::SeqCst);
        self.broadcast(|| ActorCmd::Foreground(foreground));
    }

    fn send(&self, host: &str, cmd: ActorCmd) {
        let mut actors = lock(&self.actors);
        let handle = actors
            .entry(host.to_owned())
            .or_insert_with(|| HostActor::spawn(host, Arc::clone(&self.shared)));
        let _ = handle.tx.send(cmd);
    }

    fn broadcast(&self, cmd: impl Fn() -> ActorCmd) {
        for handle in lock(&self.actors).values() {
            let _ = handle.tx.send(cmd());
        }
    }
}

/// 先中断阻塞中的 ssh 再请求停止，最多等待 `STOP_TIMEOUT` 让各主机关闭连接与 ControlMaster。
fn stop_actors(handles: Vec<HostHandle>) {
    let waiters: Vec<_> = handles
        .into_iter()
        .filter_map(|handle| {
            handle.cancel.cancel();
            let (done, wait) = mpsc::channel();
            handle.tx.send(ActorCmd::Stop(done)).ok().map(|()| wait)
        })
        .collect();
    let deadline = Instant::now() + STOP_TIMEOUT;
    for wait in waiters {
        let _ = wait.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    }
}

struct Shared {
    config: RemoteHubConfig,
    foreground: AtomicBool,
    next_conn_id: AtomicU64,
}

/// 主机线程发布的最新状态与连接；命令线程直接用其中的连接发请求，不经过主机线程排队。
struct Snapshot {
    status: RemoteHostStatus,
    conn: Option<Arc<ActiveConnection>>,
}

struct HostHandle {
    tx: mpsc::Sender<ActorCmd>,
    cancel: Arc<CancelHandle>,
    snapshot: Arc<Mutex<Snapshot>>,
}

enum ActorCmd {
    Connect,
    WaitLogin,
    CancelLogin,
    ConnectionLost(u64),
    PricingChanged,
    Foreground(bool),
    Stop(mpsc::Sender<()>),
}

/// 主机线程空闲时等待的下一次定时动作。
enum WaitMode {
    Idle,
    WaitingLogin { deadline: Instant },
    Reconnecting { attempt: usize, at: Instant },
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    fn ssh_hosts(&self) -> Result<Vec<String>, String> {
        ssh_config::hosts(&self.config.home_dir)
    }

    fn emit_status(&self, status: &RemoteHostStatus) {
        (self.config.emit)("remote-host-status", json!(status));
    }
}

struct HostActor {
    host: String,
    shared: Arc<Shared>,
    tx: mpsc::Sender<ActorCmd>,
    cancel: Arc<CancelHandle>,
    snapshot: Arc<Mutex<Snapshot>>,
    conn: Option<Arc<ActiveConnection>>,
    synced_digest: Option<String>,
    last_login_error: Option<String>,
    wait: WaitMode,
}

impl HostActor {
    fn spawn(host: &str, shared: Arc<Shared>) -> HostHandle {
        let (tx, rx) = mpsc::channel();
        let handle = HostHandle {
            tx: tx.clone(),
            cancel: Arc::default(),
            snapshot: Arc::new(Mutex::new(Snapshot {
                status: RemoteHostStatus::new(host, ConnectionState::Idle),
                conn: None,
            })),
        };
        let actor = Self {
            host: host.to_owned(),
            shared,
            tx,
            cancel: Arc::clone(&handle.cancel),
            snapshot: Arc::clone(&handle.snapshot),
            conn: None,
            synced_digest: None,
            last_login_error: None,
            wait: WaitMode::Idle,
        };
        std::thread::spawn(move || actor.run(rx));
        handle
    }

    fn run(mut self, rx: mpsc::Receiver<ActorCmd>) {
        loop {
            let wake_at = match self.wait {
                WaitMode::Idle => None,
                WaitMode::WaitingLogin { deadline } => {
                    Some(deadline.min(Instant::now() + self.shared.config.login_poll_interval))
                }
                WaitMode::Reconnecting { at, .. } => Some(at),
            };
            let received = match wake_at {
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(at) => rx.recv_timeout(at.saturating_duration_since(Instant::now())),
            };
            match received {
                Ok(cmd) => {
                    if !self.handle(cmd) {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => match self.wait {
                    WaitMode::Idle => {}
                    WaitMode::WaitingLogin { deadline } => self.poll_login(deadline),
                    WaitMode::Reconnecting { attempt, .. } => self.connect(Some(attempt)),
                },
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// 返回 false 表示主机线程应当退出。
    fn handle(&mut self, cmd: ActorCmd) -> bool {
        match cmd {
            ActorCmd::Connect => {
                if self.conn.is_none() && !matches!(self.wait, WaitMode::WaitingLogin { .. }) {
                    self.connect(None);
                }
            }
            ActorCmd::WaitLogin => {
                if self.conn.is_none() {
                    self.publish(self.status(ConnectionState::WaitingLogin));
                    self.poll_login(Instant::now() + LOGIN_POLL_TIMEOUT);
                }
            }
            ActorCmd::CancelLogin => {
                if matches!(self.wait, WaitMode::WaitingLogin { .. }) {
                    self.wait = WaitMode::Idle;
                    let error = self.last_login_error.clone();
                    self.publish(RemoteHostStatus { error, ..self.status(ConnectionState::NeedsLogin) });
                }
            }
            ActorCmd::ConnectionLost(id) => {
                if self.conn.as_ref().is_some_and(|conn| conn.id == id) {
                    self.lose_connection();
                }
            }
            ActorCmd::PricingChanged => {
                if let Some(conn) = self.conn.clone() {
                    match self.sync_pricing(&conn, self.synced_digest.as_deref()) {
                        Ok(digest) => self.synced_digest = Some(digest),
                        Err(_) => {
                            conn.close();
                            self.lose_connection();
                        }
                    }
                }
            }
            ActorCmd::Foreground(foreground) => {
                if let Some(conn) = &self.conn {
                    conn.notify("set_foreground", json!({ "foreground": foreground }));
                }
            }
            ActorCmd::Stop(done) => {
                if let Some(conn) = self.conn.take() {
                    conn.close();
                }
                self.publish(self.status(ConnectionState::Idle));
                self.shared.config.transport.close_master(&self.host);
                let _ = done.send(());
                return false;
            }
        }
        true
    }

    fn status(&self, state: ConnectionState) -> RemoteHostStatus {
        RemoteHostStatus::new(&self.host, state)
    }

    fn publish(&self, status: RemoteHostStatus) {
        self.shared.emit_status(&status);
        *lock(&self.snapshot) = Snapshot { status, conn: self.conn.clone() };
    }

    fn poll_login(&mut self, deadline: Instant) {
        self.wait = WaitMode::Idle;
        if self.shared.config.transport.check_login(&self.host) {
            self.connect(None);
        } else if Instant::now() >= deadline {
            self.publish(RemoteHostStatus {
                error: Some("等待在终端中完成登录超时（5 分钟），请重试。".into()),
                ..self.status(ConnectionState::NeedsLogin)
            });
        } else {
            self.wait = WaitMode::WaitingLogin { deadline };
        }
    }

    /// `attempt` 为 None 表示首次连接，否则是第几次自动重连；只有网络类失败会继续重试。
    fn connect(&mut self, attempt: Option<usize>) {
        self.wait = WaitMode::Idle;
        if attempt.is_none() {
            self.publish(self.status(ConnectionState::Connecting));
        }
        let Err(failure) = self.establish(attempt.is_some()) else {
            return;
        };
        let retries = self.shared.config.reconnect_delays.len();
        match attempt.map(|attempt| attempt + 1) {
            Some(next) if failure.kind == FailureKind::Unreachable && next < retries => {
                self.schedule_reconnect(next);
            }
            _ => {
                let state = match failure.kind {
                    FailureKind::NeedsLogin => {
                        self.last_login_error = Some(failure.message.clone());
                        ConnectionState::NeedsLogin
                    }
                    FailureKind::Unreachable => ConnectionState::Unreachable,
                };
                self.publish(RemoteHostStatus { error: Some(failure.message), ..self.status(state) });
            }
        }
    }

    fn lose_connection(&mut self) {
        self.conn = None;
        self.publish(RemoteHostStatus { reconnecting: true, ..self.status(ConnectionState::Connecting) });
        self.schedule_reconnect(0);
    }

    fn schedule_reconnect(&mut self, attempt: usize) {
        let at = Instant::now() + self.shared.config.reconnect_delays[attempt];
        self.wait = WaitMode::Reconnecting { attempt, at };
    }

    fn establish(&mut self, reconnecting: bool) -> Result<(), ConnectFailure> {
        if !self.shared.ssh_hosts().map_err(ConnectFailure::unreachable)?.contains(&self.host) {
            return Err(ConnectFailure::unreachable(format!("~/.ssh/config 中已没有 {}", self.host)));
        }
        let (conn, remote_digest) = match self.start()? {
            Started::Connected { conn, pricing_digest } => (conn, pricing_digest),
            Started::NeedsDeploy(uname) => {
                self.publish(RemoteHostStatus {
                    phase: Some("deploying"),
                    reconnecting,
                    ..self.status(ConnectionState::Connecting)
                });
                self.shared.config.transport.deploy(&self.host, &uname, &self.cancel)?;
                match self.start()? {
                    Started::Connected { conn, pricing_digest } => (conn, pricing_digest),
                    Started::NeedsDeploy(_) => {
                        return Err(ConnectFailure::unreachable("部署后仍无法启动远端助手"));
                    }
                }
            }
        };
        let digest = self.sync_pricing(&conn, remote_digest.as_deref()).map_err(|error| {
            conn.close();
            ConnectFailure::unreachable(format!("同步模型价格到远端失败：{error}"))
        })?;
        self.synced_digest = Some(digest);
        self.conn = Some(Arc::clone(&conn));
        self.publish(RemoteHostStatus {
            connection_id: Some(conn.id),
            ..self.status(ConnectionState::Connected)
        });
        conn.notify(
            "set_foreground",
            json!({ "foreground": self.shared.foreground.load(Ordering::SeqCst) }),
        );
        Ok(())
    }

    fn start(&self) -> Result<Started, ConnectFailure> {
        let child = self.shared.config.transport.spawn_serve(&self.host)?;
        let id = self.shared.next_conn_id.fetch_add(1, Ordering::Relaxed) + 1;
        let lost = self.tx.clone();
        ActiveConnection::start(
            id,
            &self.host,
            child,
            &self.cancel,
            Arc::clone(&self.shared.config.emit),
            move || {
                let _ = lost.send(ActorCmd::ConnectionLost(id));
            },
        )
    }

    /// 远端价格摘要与本机不同时推送整份价格，返回同步后的摘要。
    fn sync_pricing(&self, conn: &ActiveConnection, remote_digest: Option<&str>) -> Result<String, String> {
        let payload = (self.shared.config.pricing)();
        let digest = payload.digest();
        if remote_digest != Some(digest.as_str()) {
            conn.call("sync_pricing", json!({ "payload": payload }), Arc::new(|_| {}))?;
        }
        Ok(digest)
    }
}
