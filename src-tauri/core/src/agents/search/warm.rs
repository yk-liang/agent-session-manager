//! 后台预热：目录登记后逐个会话建立正文缓存，界面等待扫描或搜索结果时让出。

use super::cache::Upkeep;
use super::document::DocumentReader;
use super::{locate, lock, Scope, SearchEngine};
use crate::agents::{all_sources, AgentSource, CatalogFilter, SessionMeta};
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// 首屏目录优先；停留在其他页面时不会请求目录，超时后照常开始。
const FIRST_CATALOG_TIMEOUT: Duration = Duration::from_secs(3);
/// 与目录自动刷新一致，持续写入的会话只用约 5% 的时间重建。
const REBUILD_REST_FACTOR: u32 = 19;

pub(super) enum Task {
    Scan(&'static str),
    Index(&'static str, Arc<SessionMeta>),
    Rebuild(&'static str, Arc<SessionMeta>),
}

#[derive(Default)]
struct State {
    /// 最近登记的来源在最前。
    catalogs: VecDeque<(&'static str, std::vec::IntoIter<Arc<SessionMeta>>)>,
    /// 尚未打开过、需要自行扫描目录的来源。
    scans: VecDeque<&'static str>,
    /// 缓存成功或预热失败后源文件又有变化的会话，统一限速重建。
    outdated: VecDeque<(&'static str, Arc<SessionMeta>)>,
    rebuild_after: Option<Instant>,
    foreground: usize,
    stopped: bool,
}

impl State {
    fn interrupted(&self) -> bool {
        self.stopped || self.foreground > 0
    }

    fn take(&mut self) -> Option<Task> {
        if self.interrupted() {
            return None;
        }
        while let Some((agent, sessions)) = self.catalogs.front_mut() {
            if let Some(meta) = sessions.next() {
                return Some(Task::Index(*agent, meta));
            }
            self.catalogs.pop_front();
        }
        if let Some(agent) = self.scans.pop_front() {
            return Some(Task::Scan(agent));
        }
        if self.rebuild_after.is_some_and(|at| at > Instant::now()) {
            return None;
        }
        self.outdated.pop_front().map(|(agent, meta)| Task::Rebuild(agent, meta))
    }

    /// 被前台打断的任务排在最前，恢复后优先完成。
    fn retry(&mut self, task: Task) {
        match task {
            Task::Scan(agent) => self.scans.push_front(agent),
            Task::Index(agent, meta) | Task::Rebuild(agent, meta) => {
                self.catalogs.push_front((agent, vec![meta].into_iter()));
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Queue {
    state: Mutex<State>,
    changed: Condvar,
}

/// 存续期间后台预热让出。
pub struct Foreground<'a>(&'a Queue);

impl Drop for Foreground<'_> {
    fn drop(&mut self) {
        self.0.update(|state| state.foreground -= 1);
    }
}

impl Queue {
    fn update(&self, change: impl FnOnce(&mut State)) {
        change(&mut lock(&self.state));
        self.changed.notify_all();
    }

    pub fn foreground(&self) -> Foreground<'_> {
        self.update(|state| state.foreground += 1);
        Foreground(self)
    }

    pub fn stop(&self) {
        self.update(|state| state.stopped = true);
    }

    /// 同一来源只处理最新目录。
    pub fn refresh(&self, agent: &'static str, sessions: Vec<Arc<SessionMeta>>) {
        self.update(|state| {
            state.catalogs.retain(|(queued, _)| *queued != agent);
            state.outdated.retain(|(queued, _)| *queued != agent);
            state.catalogs.push_front((agent, sessions.into_iter()));
        });
    }

    /// 等到有可执行的任务；停止后返回 None。
    pub fn next(&self) -> Option<Task> {
        let mut state = lock(&self.state);
        loop {
            if let Some(task) = state.take() {
                return Some(task);
            }
            if state.stopped {
                return None;
            }
            let rest = state.rebuild_after.filter(|_| state.foreground == 0 && !state.outdated.is_empty());
            state = match rest {
                Some(at) => {
                    let rest = at.saturating_duration_since(Instant::now());
                    self.changed.wait_timeout(state, rest).unwrap_or_else(|e| e.into_inner()).0
                }
                None => self.changed.wait(state).unwrap_or_else(|e| e.into_inner()),
            };
        }
    }

    #[cfg(test)]
    pub fn try_next(&self) -> Option<Task> {
        lock(&self.state).take()
    }

    fn wait_first_catalog(&self) {
        drop(self.changed.wait_timeout_while(lock(&self.state), FIRST_CATALOG_TIMEOUT, |state| {
            state.catalogs.is_empty() && !state.stopped
        }));
    }
}

impl SearchEngine {
    pub(super) fn run_warming(&self) {
        let Ok(mut reader) = DocumentReader::new() else { return };
        self.warming.wait_first_catalog();
        let sources = all_sources();
        let installed: Vec<_> = sources.iter().filter(|source| source.is_installed()).map(|source| source.id()).collect();
        self.warming.update(|state| state.scans.extend(installed));
        let sources: HashMap<_, _> = sources.into_iter().map(|source| (source.id(), source)).collect();
        while let Some(task) = self.warming.next() {
            let (Task::Scan(agent) | Task::Index(agent, _) | Task::Rebuild(agent, _)) = task;
            let Some(source) = sources.get(agent) else { continue };
            let source = &**source;
            let interrupted = Cell::new(false);
            let cancelled = || {
                interrupted.set(interrupted.get() || lock(&self.warming.state).interrupted());
                interrupted.get()
            };
            match &task {
                Task::Scan(_) => self.scan(source, &cancelled),
                Task::Index(_, meta) => match self.upkeep(source, meta) {
                    Upkeep::Nothing => {}
                    Upkeep::Build => self.build(source, meta, &mut reader, &cancelled),
                    Upkeep::Rebuild => self.warming.update(|state| state.outdated.push_back((agent, meta.clone()))),
                },
                Task::Rebuild(_, meta) => {
                    if self.upkeep(source, meta) != Upkeep::Nothing {
                        let started = Instant::now();
                        self.build(source, meta, &mut reader, &cancelled);
                        let rest = started.elapsed() * REBUILD_REST_FACTOR;
                        self.warming.update(|state| state.rebuild_after = Some(Instant::now() + rest));
                    }
                }
            }
            if interrupted.get() {
                self.warming.update(|state| state.retry(task));
            }
        }
    }

    /// 从未打开过的来源按默认筛选扫描一次。结果只用于预热，不登记为可搜索的目录。
    fn scan(&self, source: &dyn AgentSource, cancelled: &dyn Fn() -> bool) {
        if lock(&self.catalogs).contains_key(&Scope::of(source)) {
            return;
        }
        if let Ok((catalog, _)) = source.prepare_catalog(CatalogFilter::default(), cancelled) {
            let (_, sessions) = locate(&catalog);
            self.warming.update(|state| state.catalogs.push_back((source.id(), sessions.into_iter())));
        }
    }
}
