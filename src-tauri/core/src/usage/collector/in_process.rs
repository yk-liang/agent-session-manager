use super::{cache_path, wake, Collection, Queue, Roots, SyncStatus, RECONCILE};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};

struct FinishSignal(Arc<(Mutex<bool>, Condvar)>);

impl Drop for FinishSignal {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.0;
        let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
        *done = true;
        cvar.notify_all();
    }
}

pub struct InProcess {
    queue: Queue,
    stop: Arc<AtomicBool>,
    status: Arc<Mutex<SyncStatus>>,
    finished: Arc<(Mutex<bool>, Condvar)>,
}

impl InProcess {
    pub fn start(emit: impl Fn(&SyncStatus) + Send + 'static) -> Self {
        let (queue, receiver) = Queue::new();
        let stop = Arc::new(AtomicBool::new(false));
        // 序号从进程启动时刻起算：远端助手重启后，前端不会把新进程的状态当作过期状态丢弃。
        let initial = SyncStatus {
            sequence: chrono::Utc::now().timestamp_millis() as u64,
            ..SyncStatus::default()
        };
        let status = Arc::new(Mutex::new(initial.clone()));
        let finished = Arc::new((Mutex::new(false), Condvar::new()));
        let worker_queue = queue.clone();
        let worker_stop = stop.clone();
        let worker_status = status.clone();
        let worker_finished = finished.clone();
        std::thread::spawn(move || {
            let _finish_signal = FinishSignal(worker_finished);
            let publish = |state: &SyncStatus| {
                *worker_status.lock().unwrap_or_else(|e| e.into_inner()) = state.clone();
                emit(state);
            };
            let cancelled = || worker_stop.load(Ordering::Relaxed);
            let mut state = initial;
            let load_roots = || {
                crate::usage::AGENTS
                    .iter()
                    .map(|&id| crate::usage::roots(id).map(|roots| (id.to_owned(), roots)))
                    .collect::<Result<Roots, String>>()
                    .map(Some)
            };
            while !cancelled() {
                let run = (|| {
                    Collection {
                        control_dir: None,
                        ledger: crate::usage::ledger::path()?,
                        cache: cache_path()?,
                        queue: worker_queue.clone(),
                        receiver: &receiver,
                    }
                    .run(
                        load_roots,
                        &cancelled,
                        &mut state,
                        &publish,
                        |_, _, _| Ok(()),
                    )
                })();
                if run.is_ok() || cancelled() {
                    break;
                }
                state.unavailable = true;
                state.syncing.clear();
                state.recollecting.clear();
                state.progress = None;
                state.sequence += 1;
                publish(&state);
                let _ = receiver.recv_timeout(RECONCILE);
            }
        });
        Self {
            queue,
            stop,
            status,
            finished,
        }
    }

    pub fn status(&self) -> SyncStatus {
        let mut status = self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        status.recollecting.extend(self.queue.queued_recollections());
        status
    }

    pub fn check_now(&self) {
        self.queue.check_now();
    }

    pub fn recollect(&self, agent: String) -> Result<SyncStatus, String> {
        if !crate::usage::AGENTS.contains(&agent.as_str()) {
            return Err("不支持的用量来源".into());
        }
        if !self.status().recollecting.contains(&agent) {
            self.queue.recollect(agent);
        }
        Ok(self.status())
    }

    pub fn ledger_changed(&self) {
        self.queue.ledger_changed();
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        wake(&self.queue.sender);
    }

    /// 请求后台采集线程退出并在有界超时内等待其收尾，避免替换重启前留下未完成的账本写入。
    pub fn stop_and_wait(&self, timeout: Duration) -> bool {
        self.stop();
        let (lock, cvar) = &*self.finished;
        let deadline = Instant::now() + timeout;
        let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
        while !*done {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (next_done, wait_result) = cvar
                .wait_timeout(done, remaining)
                .unwrap_or_else(|e| e.into_inner());
            done = next_done;
            if wait_result.timed_out() && !*done {
                return false;
            }
        }
        true
    }
}

impl Drop for InProcess {
    fn drop(&mut self) {
        self.stop();
    }
}
