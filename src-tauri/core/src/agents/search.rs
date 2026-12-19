//! 对话正文搜索：只索引用户、助手和智能体的可见正文。正文按会话压缩后仅保存在内存，随源文件版本失效。

mod cache;
mod document;
mod warm;

use memchr::memmem::Finder;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use super::{AgentSource, Catalog, SessionMeta};
use cache::{DocumentCache, DocumentKey, SourceVersion, Upkeep};
use document::{fold_case, Document, DocumentReader};

const CACHE_LIMIT: usize = 64 * 1024 * 1024;
/// 首次命中和约一屏结果时各预览一次，其余命中随最终结果返回。
const PREVIEW_COUNTS: [usize; 2] = [1, 20];

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct SessionRef {
    pub project_dir: String,
    pub session_id: String,
}

impl From<&SessionMeta> for SessionRef {
    fn from(meta: &SessionMeta) -> Self {
        Self {
            project_dir: meta.project_dir.clone(),
            session_id: meta.session_id.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    #[serde(flatten)]
    pub session: SessionRef,
    /// 与 read_session 的统一事件数组一致，uuid 用于记录变化后的再次定位。
    pub event_index: usize,
    pub event_id: Option<String>,
    pub role: &'static str,
    pub snippet: String,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub hits: Vec<SearchHit>,
    pub skipped: usize,
    pub cancelled: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Scope {
    agent: &'static str,
    root: Option<PathBuf>,
}

impl Scope {
    fn of(source: &dyn AgentSource) -> Self {
        Self {
            agent: source.id(),
            root: source.data_dir(),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// 同项目内重复 ID 无法唯一定位，记为 None，不能从重复项中任意挑一个。
type LocatedSessions = HashMap<SessionRef, Option<Arc<SessionMeta>>>;

/// 返回可定位的会话，以及其中值得预热的部分（保持目录顺序）。
fn locate(catalog: &Catalog) -> (LocatedSessions, Vec<Arc<SessionMeta>>) {
    let mut located = LocatedSessions::new();
    for meta in &catalog.sessions {
        located
            .entry(meta.into())
            .and_modify(|value| *value = None)
            .or_insert_with(|| Some(Arc::new(meta.clone())));
    }
    let warmable = catalog.sessions.iter()
        .filter(|meta| meta.has_transcript)
        .filter_map(|meta| located[&SessionRef::from(meta)].clone())
        .collect();
    (located, warmable)
}

struct SearchEngine {
    catalogs: Mutex<HashMap<Scope, LocatedSessions>>,
    documents: Mutex<DocumentCache>,
    generation: AtomicU64,
    warming: warm::Queue,
}

impl SearchEngine {
    fn new(limit: usize) -> Self {
        Self {
            catalogs: Mutex::default(),
            documents: Mutex::new(DocumentCache::new(limit)),
            generation: AtomicU64::new(0),
            warming: warm::Queue::default(),
        }
    }

    fn cancel(&self, generation: u64) {
        self.generation.fetch_max(generation, Ordering::SeqCst);
    }
    fn current(&self, generation: u64) -> bool {
        self.generation.load(Ordering::SeqCst) == generation
    }

    fn register(&self, source: &dyn AgentSource, catalog: &Catalog) {
        let scope = Scope::of(source);
        let (located, warmable) = locate(catalog);
        {
            let mut catalogs = lock(&self.catalogs);
            lock(&self.documents).retain(|key| {
                key.scope != scope || located.get(&key.session).is_some_and(Option::is_some)
            });
            catalogs.insert(scope, located);
        }
        self.warming.refresh(source.id(), warmable);
    }

    /// 尚未登记目录的来源只有预热会读取，其会话视为有效。
    fn is_listed(catalogs: &HashMap<Scope, LocatedSessions>, key: &DocumentKey, meta: &SessionMeta) -> bool {
        catalogs.get(&key.scope).is_none_or(|located| {
            located.get(&key.session)
                .and_then(Option::as_ref)
                .is_some_and(|current| current.source_files == meta.source_files)
        })
    }

    /// 持有目录锁写入缓存，与目录登记互斥，已移除的会话不会被重新写入。
    fn commit(&self, key: &DocumentKey, meta: &SessionMeta, insert: impl FnOnce(&mut DocumentCache)) {
        let catalogs = lock(&self.catalogs);
        if Self::is_listed(&catalogs, key, meta) {
            insert(&mut lock(&self.documents));
        }
    }

    /// 读取会话正文并留在 `reader` 中。读取期间源文件变化时仍可用于本次搜索，但不返回可缓存的文档。
    fn read(
        source: &dyn AgentSource,
        meta: &SessionMeta,
        version: Option<SourceVersion>,
        reader: &mut DocumentReader,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<(SourceVersion, Document)>, String> {
        let events = source.search_events_cancellable(meta, cancelled)?;
        if cancelled() {
            return Err("正文读取已取消".into());
        }
        reader.index(&events);
        match version {
            Some(version) if SourceVersion::of(meta).as_ref() == Some(&version) => {
                Ok(Some((version, reader.pack()?)))
            }
            _ => Ok(None),
        }
    }

    fn load(
        &self,
        source: &dyn AgentSource,
        key: &DocumentKey,
        meta: &SessionMeta,
        generation: u64,
        reader: &mut DocumentReader,
    ) -> Result<(), String> {
        let version = SourceVersion::of(meta);
        let cached = version.as_ref().and_then(|version| lock(&self.documents).get(key, version));
        if let Some(document) = cached {
            return reader.unpack(&document);
        }
        let cancelled = || !self.current(generation);
        if let Some((version, document)) = Self::read(source, meta, version, reader, &cancelled)? {
            self.commit(key, meta, |documents| {
                if !cancelled() {
                    documents.insert(key.clone(), version, document);
                }
            });
        }
        Ok(())
    }

    fn upkeep(&self, source: &dyn AgentSource, meta: &SessionMeta) -> Upkeep {
        let key = DocumentKey { scope: Scope::of(source), session: meta.into() };
        if !Self::is_listed(&lock(&self.catalogs), &key, meta) {
            return Upkeep::Nothing;
        }
        SourceVersion::of(meta)
            .map_or(Upkeep::Nothing, |version| lock(&self.documents).upkeep(&key, &version))
    }

    /// 预热一条会话；未能缓存时记下读取前的版本，搜索仍会按需读取。
    fn build(
        &self,
        source: &dyn AgentSource,
        meta: &SessionMeta,
        reader: &mut DocumentReader,
        cancelled: &dyn Fn() -> bool,
    ) {
        let key = DocumentKey { scope: Scope::of(source), session: meta.into() };
        let previous = lock(&self.documents).document(&key);
        let Some(version) = SourceVersion::of(meta) else { return };
        let result = Self::read(source, meta, Some(version.clone()), reader, cancelled);
        reader.release();
        let document = match result {
            Ok(Some((_, document))) => Some(document),
            // 被前台请求打断时由预热队列重排，不算未能缓存。
            _ if cancelled() => return,
            _ => None,
        };
        self.commit(&key, meta, |documents| {
            documents.finish_warmup(previous.as_ref(), key.clone(), version, document);
        });
    }

    fn search(
        &self,
        source: &dyn AgentSource,
        targets: &[SessionRef],
        query: &str,
        generation: u64,
        preview: &dyn Fn(&[SearchHit]),
    ) -> Result<SearchResult, String> {
        self.cancel(generation);
        let query = query.trim();
        if query.chars().count() > 256 {
            return Err("搜索词最多 256 个字符".into());
        }
        let mut result = SearchResult::default();
        if !self.current(generation) {
            result.cancelled = true;
            return Ok(result);
        }
        if query.is_empty() {
            return Ok(result);
        }
        let needle: String = fold_case(query).collect();
        let needle = Finder::new(&needle);
        let scope = Scope::of(source);
        let candidates: Vec<(DocumentKey, Option<Arc<SessionMeta>>)> = {
            let catalogs = lock(&self.catalogs);
            let catalog = catalogs.get(&scope);
            let mut seen = HashSet::new();
            targets
                .iter()
                .filter(|session| seen.insert(*session))
                .map(|session| {
                    let key = DocumentKey { scope: scope.clone(), session: session.clone() };
                    (key, catalog.and_then(|c| c.get(session)).and_then(Clone::clone))
                })
                .collect()
        };
        {
            let mut documents = lock(&self.documents);
            if self.current(generation) {
                documents.begin_round(candidates.iter().map(|(key, _)| key));
            }
        }
        let mut reader = DocumentReader::new()?;
        for (key, meta) in &candidates {
            if !self.current(generation) {
                break;
            }
            let Some(meta) = meta else {
                result.skipped += 1;
                continue;
            };
            if !meta.has_transcript {
                continue;
            }
            if self.load(source, key, meta, generation, &mut reader).is_err() {
                result.skipped += 1;
                continue;
            }
            let Some(hit) = reader.find(&key.session, &needle) else { continue };
            result.hits.push(hit);
            if PREVIEW_COUNTS.contains(&result.hits.len()) && self.current(generation) {
                preview(&result.hits);
            }
        }
        if !self.current(generation) {
            result.cancelled = true;
            result.hits.clear();
        }
        Ok(result)
    }
}

fn engine() -> &'static SearchEngine {
    static ENGINE: OnceLock<SearchEngine> = OnceLock::new();
    ENGINE.get_or_init(|| SearchEngine::new(CACHE_LIMIT))
}

/// 登记可搜索的目录，其中新增或变化的会话随后在后台预热。
pub fn register(source: &dyn AgentSource, catalog: &Catalog) {
    engine().register(source, catalog);
}
pub fn cancel(generation: u64) {
    engine().cancel(generation);
}
#[cfg(test)]
pub fn next_generation() -> u64 {
    engine().generation.fetch_add(1, Ordering::SeqCst) + 1
}
/// `preview` 收到截至当时的全部命中；取消后不再调用。
pub fn search(
    source: &dyn AgentSource,
    targets: &[SessionRef],
    query: &str,
    generation: u64,
    preview: &dyn Fn(&[SearchHit]),
) -> Result<SearchResult, String> {
    engine().search(source, targets, query, generation, preview)
}

/// 启动后台预热，覆盖全部已安装来源；停止后不再恢复。
pub fn start_warming() {
    std::thread::spawn(|| engine().run_warming());
}
pub fn stop_warming() {
    engine().warming.stop();
}
/// 界面等待结果期间持有，后台预热随之让出。
pub fn foreground() -> warm::Foreground<'static> {
    engine().warming.foreground()
}

#[cfg(test)]
mod tests;
