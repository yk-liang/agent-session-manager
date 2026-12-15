//! 解析 Codex 分页日志。详情沿分叉边界恢复共同历史，目录和搜索按会话自身的记录统计。
use super::*;
use crate::agents::{catalog_cache::FileCache, check_catalog_cancelled};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

#[derive(Clone, Deserialize, PartialEq, Eq)]
pub(super) struct HistoryBase {
    thread_id: String,
    end_byte_offset: Option<u64>,
    end_ordinal_exclusive: Option<u64>,
}

pub(super) struct Page {
    pub path: PathBuf,
    pub header: ParsedRollout,
}

#[derive(Default)]
pub(super) struct EventDedup {
    seen: HashMap<[u8; 32], u32>,
    current: HashMap<[u8; 32], u32>,
}

impl EventDedup {
    pub fn begin_page(&mut self) {
        self.current.clear();
    }

    pub fn include(&mut self, record: &Value) -> bool {
        // 只消除跨文件的重放；同一页中同时间、同文本的多次真实消息仍按出现次数保留。
        let bytes = serde_json::to_vec(&(record.get("timestamp"), record.get("payload")))
            .unwrap_or_default();
        let hash: [u8; 32] = Sha256::digest(bytes).into();
        let count = self.current.entry(hash).or_default();
        *count += 1;
        *count > self.seen.get(&hash).copied().unwrap_or(0)
    }

    pub fn commit_page(&mut self) {
        // 本页解压或边界校验失败时会被丢弃，不能提前吞掉后续页里重放的有效消息。
        for (hash, count) in self.current.drain() {
            let previous = self.seen.entry(hash).or_default();
            *previous = (*previous).max(count);
        }
    }
}

pub(super) fn read_header(path: &PathBuf) -> Result<(Option<ParsedRollout>, Vec<String>), String> {
    static HEADERS: OnceLock<FileCache<(Option<ParsedRollout>, Vec<String>)>> = OnceLock::new();
    HEADERS.get_or_init(|| FileCache::new(4096)).load(
        "codex-header",
        std::slice::from_ref(path),
        || Ok(read_rollout(path, ReadMode::Header, ReadLimit::default(), None, &mut super::wrappers::Activity::default(), &|| false).split()),
        |(header, warnings)| header.is_some() && warnings.is_empty(),
    )
}

pub(super) fn read_headers(
    paths: &[PathBuf],
    warnings: &mut Vec<String>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<Page>, String> {
    let mut pages = read_all_headers(paths, warnings, cancelled)?;
    let by_path: HashMap<_, _> = pages
        .iter()
        .enumerate()
        .map(|(i, p)| (p.path.clone(), i))
        .collect();
    let mut compressed_copies = HashSet::new();
    for page in &pages {
        if page.path.extension().is_some_and(|ext| ext == "zst") {
            if let Some(&i) = by_path.get(&page.path.with_extension("")) {
                // 压缩替换短暂重叠时优先使用仍可追加的原文。
                if same_rollout_identity(&page.header, &pages[i].header) {
                    compressed_copies.insert(page.path.clone());
                } else {
                    warnings.push(format!("原文与压缩副本的会话身份不一致：{:?}", page.path));
                }
            }
        }
    }
    pages.retain(|page| !compressed_copies.contains(&page.path));
    Ok(pages)
}

pub(super) fn validate_delete_copies(pages: &[&Page], targets: &HashSet<&str>) -> Result<(), String> {
    let by_path: HashMap<_, _> = pages.iter().map(|page| (&page.path, &page.header)).collect();
    for page in pages.iter().filter(|page| targets.contains(page.header.session_id.as_str())) {
        let (plain, compressed) = if page.path.extension().is_some_and(|ext| ext == "zst") {
            (page.path.with_extension(""), page.path.clone())
        } else {
            (page.path.clone(), page.path.with_extension("jsonl.zst"))
        };
        for path in [plain, compressed] {
            if path == page.path || !super::super::present(&path)? { continue; }
            if !by_path.get(&path).is_some_and(|header| same_rollout_identity(&page.header, header)) {
                return Err(format!("Codex 日志和压缩副本的身份无法确认：{path:?}"));
            }
        }
    }
    Ok(())
}

pub(super) fn validate_delete_references(pages: &[&Page], targets: &HashSet<&str>) -> Result<(), String> {
    let mut physical_ids = HashMap::<String, &str>::new();
    for page in pages {
        let id = page.header.session_id.as_str();
        if !targets.contains(id) && filename_id(&page.path).is_some_and(|id| targets.contains(id)) {
            return Err(format!("Codex 文件名与会话身份冲突：{:?}", page.path));
        }
        for physical in [storage_id(page), filename_id(&page.path).unwrap_or(id).to_owned()] {
            if let Some(previous) = physical_ids.insert(physical, id) {
                if id != previous && (targets.contains(id) || targets.contains(previous)) {
                    return Err("Codex 日志的物理标识重复，无法确认删除范围".into());
                }
            }
        }
    }
    for page in pages.iter().filter(|page| !targets.contains(page.header.session_id.as_str())) {
        let references = page.header.history_base.as_ref().is_some_and(|base| {
            physical_ids.get(&base.thread_id).is_some_and(|id| targets.contains(id))
        });
        let attached = page.header.attached_thread && page.header.forked_from.as_deref().is_some_and(|id| targets.contains(id));
        if references || attached {
            return Err(format!("Codex 会话 {} 仍引用待删会话的历史", page.header.session_id));
        }
    }
    Ok(())
}

pub(super) fn filename_id(path: &Path) -> Option<&str> {
    let filename = path.file_name()?.to_str()?;
    let stem = filename.strip_suffix(".jsonl.zst").or_else(|| filename.strip_suffix(".jsonl"))?;
    let id = stem.get(stem.len().checked_sub(36)?..)?;
    id.bytes().enumerate().all(|(i, byte)| {
        if matches!(i, 8 | 13 | 18 | 23) { byte == b'-' } else { byte.is_ascii_hexdigit() }
    }).then_some(id)
}

pub(super) fn read_all_headers(
    paths: &[PathBuf],
    warnings: &mut Vec<String>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<Page>, String> {
    scan_headers(paths, cancelled, |_, diagnostics| warnings.extend(diagnostics))
}

pub(super) fn scan_headers(
    paths: &[PathBuf],
    cancelled: &dyn Fn() -> bool,
    mut report: impl FnMut(&Path, Vec<String>),
) -> Result<Vec<Page>, String> {
    let mut pages = Vec::new();
    for path in paths {
        check_catalog_cancelled(cancelled)?;
        let (header, ws) = read_header(path)?;
        if !ws.is_empty() {
            report(path, ws);
        }
        if let Some(header) = header {
            pages.push(Page {
                path: path.clone(),
                header,
            });
        }
    }
    pages.sort_by(|a, b| {
        super::super::timestamp(a.header.created_ts.as_deref())
            .cmp(&super::super::timestamp(b.header.created_ts.as_deref()))
            .then(a.path.cmp(&b.path))
    });
    Ok(pages)
}

pub(super) type PageGroups = BTreeMap<String, Vec<Page>>;

pub(super) fn group_pages(pages: Vec<Page>) -> PageGroups {
    let mut groups: BTreeMap<String, Vec<Page>> = BTreeMap::new();
    for page in pages {
        groups
            .entry(page.header.session_id.clone())
            .or_default()
            .push(page);
    }
    groups
}

fn storage_stem(path: &Path) -> &str {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    name.strip_suffix(".jsonl.zst")
        .or_else(|| name.strip_suffix(".jsonl"))
        .unwrap_or(name)
}

fn storage_id(page: &Page) -> String {
    let stem = storage_stem(&page.path);
    // 文件名仅用来定位 history_base 引用的物理页；会话身份始终来自已解析的 session_meta。
    stem.rsplit_once('_')
        .map(|(_, id)| id.to_string())
        .unwrap_or_else(|| page.header.session_id.clone())
}

pub(super) fn is_root_page(path: &Path, session_id: &str) -> bool {
    storage_stem(path).strip_suffix(session_id).is_some_and(|prefix| prefix.ends_with('-'))
}

/// 续页可能重复携带 forked_from_id；只有以本会话 ID 命名的起始页可以跨到祖先会话。
fn fork_parent(page: &Page) -> Option<&str> {
    let parent = page.header.forked_from.as_deref()?;
    (parent != page.header.session_id && is_root_page(&page.path, &page.header.session_id))
        .then_some(parent)
}

fn index_pages(pages: &[Page]) -> Result<HashMap<String, &Page>, String> {
    let mut index = HashMap::new();
    for page in pages {
        if index.insert(storage_id(page), page).is_some() {
            return Err("历史分页的物理标识重复，无法确定日志顺序".into());
        }
    }
    Ok(index)
}

/// 子会话可以从父会话显示的任意一轮再次分叉，引用的物理页可能实际属于更早的祖先。
struct PageLookup<'a> {
    current_thread: HashMap<String, &'a Page>,
    groups: Option<&'a PageGroups>,
    visited_threads: HashSet<&'a str>,
}

impl<'a> PageLookup<'a> {
    fn predecessor(&mut self, page: &'a Page, id: &str) -> Result<Option<&'a Page>, String> {
        let mut parent = fork_parent(page);
        loop {
            if let Some(&previous) = self.current_thread.get(id) {
                return Ok(Some(previous));
            }
            let Some(parent_id) = parent else {
                return Err(format!("会话 {} 缺少历史分页 {id}", page.header.session_id));
            };
            let Some(groups) = self.groups else { return Ok(None) };
            let Some(pages) = groups.get(parent_id) else {
                return Err(format!("找不到父会话 {parent_id}，无法读取分叉前的历史分页 {id}"));
            };
            if !self.visited_threads.insert(parent_id) {
                return Err("历史分页存在循环引用".into());
            }
            self.current_thread = index_pages(pages)?;
            parent = pages.iter().find_map(fork_parent);
        }
    }
}

type Segment<'a> = (&'a Page, ReadLimit);

fn resolve<'a>(
    pages: &'a [Page],
    groups: Option<&'a PageGroups>,
) -> (Vec<Segment<'a>>, Vec<String>) {
    let Some(mut current) = pages.last() else {
        return (vec![], vec![]);
    };
    if !pages.iter().all(|p| p.header.paginated) {
        return (pages.iter().map(|p| (p, ReadLimit::default())).collect(), vec![]);
    }
    let mut lookup = PageLookup {
        current_thread: match index_pages(pages) {
            Ok(index) => index,
            Err(error) => return (vec![(current, ReadLimit::default())], vec![error]),
        },
        groups,
        visited_threads: HashSet::from([current.header.session_id.as_str()]),
    };
    let mut limit = ReadLimit::default();
    let mut chain = Vec::new();
    let mut visited = HashSet::new();
    let mut warnings = Vec::new();
    loop {
        if !visited.insert(&current.path) {
            warnings.push("历史分页存在循环引用".into());
            break;
        }
        chain.push((current, limit));
        let Some(base) = current.header.history_base.as_ref() else {
            break;
        };
        if base.end_ordinal_exclusive == Some(0) {
            break; // 从第一条记录之前分叉，没有要继承的事件。
        }
        let previous = match lookup.predecessor(current, &base.thread_id) {
            Ok(Some(page)) => page,
            Ok(None) => break,
            Err(error) => {
                warnings.push(error);
                break;
            }
        };
        if base.end_byte_offset.is_none() && base.end_ordinal_exclusive.is_none() {
            warnings.push("历史分页引用缺少有效读取边界".into());
            break;
        }
        // 压缩页的文件头无法确定正文长度；完整解析或读取受限前缀时再复核该边界。
        if base
            .end_byte_offset
            .zip(previous.header.decoded_size_bytes)
            .is_some_and(|(end, size)| end > size)
        {
            warnings.push("历史分页被截断，读取边界超出文件大小".into());
            break;
        }
        current = previous;
        limit = ReadLimit {
            bytes: base.end_byte_offset,
            // 序号沿整条历史递增，字节偏移只属于被引用的物理页。
            ordinal: limit.ordinal.into_iter().chain(base.end_ordinal_exclusive).min(),
        };
    }
    chain.reverse();
    (chain, warnings)
}

/// 列表、搜索只索引本会话自己的页面，避免在每个分支下重复计数或命中同一段对话。
pub(super) fn read(
    pages: &[Page],
    mode: ReadMode,
    cancelled: &dyn Fn() -> bool,
) -> Result<(SessionDetail, Vec<String>), String> {
    read_history(pages, mode, None, cancelled)
}

pub(super) fn read_history(
    pages: &[Page],
    mode: ReadMode,
    groups: Option<&PageGroups>,
    cancelled: &dyn Fn() -> bool,
) -> Result<(SessionDetail, Vec<String>), String> {
    let (chain, mut warnings) = resolve(pages, groups);
    // 目录统计可读取的本地片段；历史引用缺失在打开具体详情时提示，避免启动时反复告警。
    if mode == ReadMode::Summary {
        warnings.clear();
    }
    // 每个逻辑会话单独处理去重和工具配对，使两条分支各自新增的消息保持独立。
    let mut threads = chain.chunk_by(|(a, _), (b, _)| a.header.session_id == b.header.session_id);
    let own = threads.next_back().ok_or("缺少 Codex 会话日志")?;
    let mut prefix = Vec::new();
    for ancestor in threads {
        match read_chain(ancestor, mode, &mut warnings, cancelled) {
            Ok(part) => prefix.extend(part.events),
            Err(error) => warnings.push(error),
        }
    }
    let mut detail = read_chain(own, mode, &mut warnings, cancelled)?;
    detail.meta.size_bytes = Some(pages.iter().map(|p| p.header.size_bytes).sum());
    detail.meta.source_files = pages.iter().map(|p| p.path.clone()).collect();
    if !prefix.is_empty() {
        detail.inherited += prefix.len();
        prefix.append(&mut detail.events);
        detail.events = prefix;
    }
    Ok((detail, warnings))
}

fn read_chain(
    chain: &[Segment<'_>],
    mode: ReadMode,
    warnings: &mut Vec<String>,
    cancelled: &dyn Fn() -> bool,
) -> Result<SessionDetail, String> {
    let latest = chain.last().ok_or("缺少 Codex 会话日志")?.0;
    let mut meta = to_meta(&latest.header, None);
    meta.first_ts = None;
    meta.last_ts = None;
    let mut events = Vec::new();
    let mut inherited = 0;
    let mut has_activity = false;
    let mut dedup = EventDedup::default();
    let mut activity = super::wrappers::Activity::default();
    let multiple_pages = chain.iter().filter(|(_, l)| l.bytes != Some(0)).count() > 1;
    for &(page, limit) in chain {
        check_catalog_cancelled(cancelled)?;
        if limit.bytes == Some(0) {
            continue;
        }
        dedup.begin_page();
        let (parsed, ws) = read_rollout(
            &page.path,
            mode,
            limit,
            if multiple_pages {
                Some(&mut dedup)
            } else {
                None
            },
            &mut activity,
            cancelled,
        )
        .split();
        warnings.extend(ws);
        let Some(mut p) = parsed else { continue };
        if !same_rollout_identity(&p, &page.header) {
            return Err("会话来源已变化，请刷新后重试".into());
        }
        dedup.commit_page();
        let first = super::super::timestamp(p.first_ts.as_deref());
        let previous = super::super::timestamp(meta.first_ts.as_deref());
        if first.is_some() && (previous.is_none() || first < previous) {
            meta.first_ts = p.first_ts;
        }
        if super::super::timestamp(p.last_ts.as_deref()) > super::super::timestamp(meta.last_ts.as_deref()) {
            meta.last_ts = p.last_ts;
        }
        if meta.title.is_none() {
            meta.title = p.first_user_text;
        }
        // 只沿有效分页前缀推进模型；新页未重复写模型时继续保留父历史的已知值。
        if let Some(model) = &meta.model {
            for event in &mut p.events {
                if event["type"] == "assistant" && event["message"]["model"].is_null() {
                    event["message"]["model"] = serde_json::json!(model);
                }
            }
        }
        if p.model.is_some() {
            meta.model = p.model;
        }
        meta.user_count += p.user_count;
        meta.assistant_count += p.assistant_count;
        meta.real_user_count += p.real_user_count;
        meta.assistant_text_count += p.assistant_text_count;
        has_activity |= p.has_activity;
        if events.is_empty() {
            inherited = p.inherited;
        }
        events.extend(p.events);
    }
    let thread = meta.codex.as_mut().unwrap();
    thread.empty = Some(!has_activity && meta.real_user_count == 0);
    activity.remove_redundant_scripts(&mut events, &mut inherited);
    Ok(SessionDetail { meta, events, inherited, warnings: Vec::new() })
}

/// 子智能体分叉时 Codex 只复制精简后的父会话历史，执行记录等事件不会随副本保留。
/// 副本中的响应项沿用父会话的 ID：最后一个对应得上的位置之前改用父会话的完整记录，之后的副本原样保留。
pub(super) fn adopt_parent_history(detail: &mut SessionDetail, parent: Vec<Value>) {
    let item = |event: &Value| event["uuid"].as_str()?.split_once('@').map(|(id, _)| id.to_owned());
    let positions: HashMap<String, usize> = parent.iter().enumerate()
        .filter_map(|(index, event)| Some((item(event)?, index)))
        .collect();
    let Some((copy_end, parent_end)) = detail.events[..detail.inherited].iter().enumerate().rev()
        .find_map(|(index, event)| Some((index, *positions.get(&item(event)?)?)))
    else {
        return;
    };
    let mut events = parent;
    events.truncate(parent_end + 1);
    detail.inherited = events.len() + detail.inherited - copy_end - 1;
    events.extend(detail.events.drain(copy_end + 1..));
    detail.events = events;
}
