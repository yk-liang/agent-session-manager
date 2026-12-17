mod annotations;
mod deletion;
mod empty;
pub(crate) mod models;
pub(crate) mod proto;
pub(crate) mod storage;
mod steps;
mod summaries;
mod tools;
mod transcript;

use super::lineage::{Lineage, Node};
use super::deletion::{EmptySessionCleanup, Outcome, PreserveUsage};
use super::search::SessionRef;
use super::{
    assemble_catalog, expand_tilde, read_dir_warned, AgentSource, AgentWatchPaths, Catalog,
    CatalogFilter, DeletePolicy, ForkKind, SessionDetail, SessionMeta,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
use summaries::Index;

const SUMMARY_CACHE_KIND: &str = "antigravity-v5";
const CLI_DATA_ROOT: &str = ".gemini/antigravity-cli";

const DEFAULT_ROOTS: [&str; 6] = [
    CLI_DATA_ROOT,
    ".gemini/antigravity",
    ".gemini/antigravity-ide",
    ".gemini/antigravity-backup",
    ".gemini/antigravity-acp",
    ".config/antigravity",
];

fn data_roots() -> (Vec<PathBuf>, bool) {
    if let Ok(value) = std::env::var("ANTIGRAVITY_DATA_DIR") {
        let paths: Vec<_> = value
            .split(',')
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(expand_tilde)
            .filter_map(|path| std::path::absolute(path).ok())
            .collect();
        if !paths.is_empty() {
            return (paths, true);
        }
    }
    let home = dirs::home_dir().unwrap_or_default();
    (
        DEFAULT_ROOTS.iter().map(|path| home.join(path)).collect(),
        false,
    )
}

pub(crate) fn conversation_dirs() -> Vec<PathBuf> {
    let (roots, custom) = data_roots();
    let mut dirs = Vec::new();
    for root in roots {
        let nested = root.join("conversations");
        let dir = if custom && !nested.is_dir() {
            root
        } else {
            nested
        };
        let dir = dir.canonicalize().unwrap_or(dir);
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

pub(crate) fn is_conversation(name: &str) -> bool {
    name != summaries::DATABASE && name.ends_with(".db")
}

fn is_cli(path: &Path) -> bool {
    path.components()
        .any(|part| part.as_os_str() == "antigravity-cli")
}

fn candidate_files(roots: &[PathBuf], warnings: &mut Vec<String>) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for root in roots {
        match fs::metadata(root) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            _ => {}
        }
        paths.extend(
            read_dir_warned(root, warnings)
                .into_iter()
                .filter_map(|entry| {
                    let name = entry.file_name();
                    if !name.to_str().is_some_and(is_conversation) {
                        return None;
                    }
                    match entry.file_type() {
                        Ok(kind) if kind.is_file() => Some(entry.path()),
                        Ok(_) => None,
                        Err(error) => {
                            warnings.push(super::diagnostics::io(
                                "catalog",
                                "file_type",
                                &entry.path(),
                                &error,
                            ));
                            None
                        }
                    }
                }),
        );
    }
    paths.sort();
    paths
}

fn catalog_in(roots: &[PathBuf], filter: CatalogFilter, cancelled: &dyn Fn() -> bool) -> Result<Catalog, String> {
    let mut warnings = Vec::new();
    let mut sessions = BTreeMap::<_, SessionMeta>::new();
    let managed_root = dirs::home_dir().and_then(|home| deletion::managed_root(&home, roots));
    for root in roots {
        for mut meta in root_sessions(root, &mut warnings, cancelled)? {
            if filter.include_empty || !meta.is_empty() {
                meta.can_delete = Some(managed_root.as_ref() == Some(root) && deletion::valid_id(&meta.session_id));
                let key = (meta.project_dir.clone(), meta.session_id.clone());
                if sessions.get(&key).is_none_or(|old| prefer(&meta, old)) {
                    sessions.insert(key, meta);
                }
            }
        }
    }
    let mut catalog = assemble_catalog(
        sessions
            .into_values()
            // 跨目录去重后再按归档过滤，避免旧备份目录里的未归档副本把当前已归档会话重新拉出来。
            .filter(|meta| filter.include_archived || !meta.archived)
            .map(|meta| {
                let display = meta.cwd.clone().unwrap_or_else(|| "(未知目录)".into());
                (meta, display)
            })
            .collect(),
    );
    catalog.warnings = warnings;
    Ok(catalog)
}

fn summary(path: &Path) -> Result<(SessionMeta, Vec<String>), String> {
    let sources = [path.to_path_buf(), super::scanning::sqlite_wal_path(path)];
    super::catalog_cache::summary(SUMMARY_CACHE_KIND, &sources, || {
        let detail = transcript::read(path, false)?;
        Ok((detail.meta, detail.warnings))
    })
}

fn node(meta: &SessionMeta, index: &Index) -> Node {
    let summary = index.get(&meta.session_id);
    let parent = summary.and_then(|summary| summary.parent_id.clone());
    Node { child: summary.is_some_and(|summary| summary.child), ..Node::new(meta.location(), parent) }
}

/// 判定会话归档状态：自身 `annotations/<id>.pbtxt` 优先；
/// 子智能体和侧问在桌面端无独立归档入口，未单独标注时沿父链继承归档状态，普通分支保持独立。
fn resolve_archived(
    meta: &SessionMeta,
    index: &Index,
    mut lookup: impl FnMut(&str) -> Option<bool>,
) -> bool {
    if let Some(archived) = lookup(&meta.session_id) {
        return archived;
    }
    let start = if meta.subagent.is_some() {
        index
            .get(&meta.session_id)
            .and_then(|summary| summary.parent_id.as_deref())
            .or_else(|| meta.subagent.as_ref().and_then(|sub| sub.parent_id.as_deref()))
    } else if let Some(fork) = meta.fork.as_ref().filter(|fork| fork.kind == ForkKind::SideQuestion) {
        fork.parent_id.as_deref()
    } else {
        return false;
    };
    let mut seen = HashSet::from([meta.session_id.as_str()]);
    let mut current = start;
    while let Some(parent_id) = current.filter(|id| seen.insert(id)) {
        if let Some(archived) = lookup(parent_id) {
            return archived;
        }
        current = index
            .get(parent_id)
            .and_then(|summary| summary.parent_id.as_deref())
            .or_else(|| index.fork_parent(parent_id));
    }
    false
}

/// 一个会话目录内的全部会话摘要，子会话关系按该目录的索引解析。
fn root_sessions(root: &Path, warnings: &mut Vec<String>, cancelled: &dyn Fn() -> bool) -> Result<Vec<SessionMeta>, String> {
    super::check_catalog_cancelled(cancelled)?;
    let index = load_index(root, warnings);
    let annotations = annotations::read_dir(root, warnings);
    let mut sessions = Vec::new();
    for path in candidate_files(&[root.to_path_buf()], warnings) {
        super::check_catalog_cancelled(cancelled)?;
        match summary(&path) {
            Ok((mut meta, ws)) => {
                warnings.extend(ws);
                summaries::apply(&mut meta, &path, &index);
                sessions.push(meta);
            }
            Err(error) => warnings.push(error),
        }
    }
    let lineage = Lineage::new(sessions.iter().map(|meta| node(meta, &index)));
    for meta in &mut sessions {
        meta.subagent = lineage.subagent(&meta.session_id);
        if meta.subagent.is_some() {
            meta.fork = None;
        }
        meta.archived = resolve_archived(meta, &index, |id| annotations.get(id).copied());
    }
    Ok(sessions)
}

/// 打开详情时只需目标会话及其祖先就能确定父会话与项目归属，与目录扫描的结果一致。
fn ancestry(root: &Path, index: &Index, meta: &SessionMeta) -> Option<super::Subagent> {
    let mut nodes = vec![node(meta, index)];
    let mut seen = std::collections::HashSet::from([meta.session_id.clone()]);
    let mut parent = index.get(&meta.session_id).and_then(|summary| summary.parent_id.clone());
    while let Some(id) = parent.filter(|id| super::claude_family::is_session_id(id) && seen.insert(id.clone())) {
        let path = root.join(format!("{id}.db"));
        if !path.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
            break;
        }
        let Ok((mut ancestor, _)) = summary(&path) else { break };
        summaries::apply(&mut ancestor, &path, index);
        parent = index.get(&id).and_then(|summary| summary.parent_id.clone());
        nodes.push(node(&ancestor, index));
    }
    Lineage::new(nodes).subagent(&meta.session_id)
}

fn load_index(root: &Path, warnings: &mut Vec<String>) -> Index {
    summaries::read(&summaries::path(root)).unwrap_or_else(|error| {
        warnings.push(error);
        Default::default()
    })
}

/// 同一会话的多份副本中，有内容的优先于空副本，避免隐藏空会话时连带隐藏已有对话。
fn prefer(next: &SessionMeta, old: &SessionMeta) -> bool {
    (
        !next.is_empty(),
        super::timestamp(next.last_ts.as_deref()),
        next.user_count,
        next.assistant_count,
        next.entrypoint.as_deref() == Some("cli"),
    ) > (
        !old.is_empty(),
        super::timestamp(old.last_ts.as_deref()),
        old.user_count,
        old.assistant_count,
        old.entrypoint.as_deref() == Some("cli"),
    )
}

fn read_session_in(
    roots: &[PathBuf],
    project_dir: &str,
    session_id: &str,
) -> Result<SessionDetail, String> {
    let mut warnings = Vec::new();
    let mut detail: Option<SessionDetail> = None;
    let managed_root = dirs::home_dir().and_then(|home| deletion::managed_root(&home, roots));
    for path in candidate_files(roots, &mut warnings) {
        if path.file_stem().and_then(|stem| stem.to_str()) != Some(session_id) {
            continue;
        }
        let Some(root) = path.parent() else { continue };
        let index = load_index(root, &mut warnings);
        match transcript::read(&path, true) {
            Ok(mut next) => {
                summaries::apply(&mut next.meta, &path, &index);
                next.meta.subagent = ancestry(root, &index, &next.meta);
                if next.meta.subagent.is_some() {
                    next.meta.fork = None;
                }
                next.meta.archived = resolve_archived(&next.meta, &index, |id| {
                    annotations::read_one(root, id, &mut warnings)
                });
                if next.meta.project_dir == project_dir
                    && detail.as_ref().is_none_or(|old| prefer(&next.meta, &old.meta))
                {
                    next.meta.can_delete =
                        Some(managed_root.as_deref() == Some(root) && deletion::valid_id(session_id));
                    detail = Some(next);
                }
            }
            Err(error) => warnings.push(error),
        }
    }
    if let Some(mut detail) = detail {
        detail.warnings.extend(warnings);
        return Ok(detail);
    }
    Err(warnings
        .into_iter()
        .next()
        .unwrap_or_else(|| "Antigravity 会话不存在或项目已变化".into()))
}

/// 永久删除使用的 agy 可执行文件和主目录。
fn cli() -> Result<(PathBuf, PathBuf), String> {
    let bin = super::find_executable("agy").ok_or("未找到 agy，请安装支持会话删除的 Antigravity CLI")?;
    let home = dirs::home_dir().ok_or("无法确定 Antigravity CLI 的主目录")?;
    Ok((bin, home))
}

pub struct AntigravitySource;

impl AgentSource for AntigravitySource {
    fn id(&self) -> &'static str {
        "antigravity"
    }
    fn display_name(&self) -> &'static str {
        "Antigravity"
    }
    fn is_installed(&self) -> bool {
        conversation_dirs().iter().any(|dir| dir.is_dir())
    }
    fn supports_archived_sessions(&self) -> bool {
        true
    }
    fn data_dir(&self) -> Option<PathBuf> {
        let (roots, _) = data_roots();
        roots
            .iter()
            .find(|root| root.join("conversations").is_dir())
            .or_else(|| roots.iter().find(|root| root.is_dir()))
            .or_else(|| roots.first())
            .cloned()
    }
    fn watch_locations(&self) -> Vec<(PathBuf, AgentWatchPaths)> {
        conversation_dirs().into_iter().flat_map(|root| {
            let index_root = summaries::path(&root).parent().unwrap_or(&root).to_path_buf();
            let annotations_dir = annotations::dir(&root);
            [
                (root, self.watch_paths()),
                (index_root, AgentWatchPaths {
                    root_files: vec![summaries::DATABASE, summaries::DATABASE_WAL],
                    ..Default::default()
                }),
                (annotations_dir, AgentWatchPaths {
                    root_file_patterns: vec![("", ".pbtxt")],
                    ..Default::default()
                }),
            ]
        }).collect()
    }
    fn watch_paths(&self) -> AgentWatchPaths {
        AgentWatchPaths {
            root_file_patterns: vec![("", ".db"), ("", ".db-wal")],
            ..Default::default()
        }
    }
    fn scan_catalog(
        &self,
        filter: CatalogFilter,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Catalog, String> {
        catalog_in(&conversation_dirs(), filter, cancelled)
    }
    fn read_session(&self, project_dir: &str, session_id: &str) -> Result<SessionDetail, String> {
        read_session_in(&conversation_dirs(), project_dir, session_id)
    }
    fn search_events(&self, meta: &SessionMeta) -> Result<Vec<Value>, String> {
        let path = meta.source_files.first().ok_or("缺少会话文件定位信息")?;
        let root = path.parent().ok_or("缺少会话目录")?;
        let index = summaries::read(&summaries::path(root)).unwrap_or_default();
        let mut detail = transcript::read(path, true)?;
        summaries::apply(&mut detail.meta, path, &index);
        if detail.meta.session_id != meta.session_id || detail.meta.project_dir != meta.project_dir
        {
            return Err("会话来源已变化，请刷新后重试".into());
        }
        Ok(detail.events.split_off(detail.inherited))
    }
    fn delete_policy(&self) -> DeletePolicy {
        let root = dirs::home_dir().and_then(|home| deletion::managed_root(&home, &conversation_dirs()));
        deletion::policy(root.as_deref(), super::find_executable("agy").as_deref())
    }
    fn empty_session_cleanup(&self) -> Option<&dyn EmptySessionCleanup> {
        (self.delete_policy() == DeletePolicy::Permanent).then_some(self as &dyn EmptySessionCleanup)
    }
    fn delete_sessions(
        &self,
        sessions: &[SessionRef],
        preserve: &mut dyn PreserveUsage,
        outcome: &mut Outcome<'_>,
    ) -> Result<(), String> {
        let (bin, home) = cli()?;
        deletion::delete(&bin, &home, &conversation_dirs(), sessions, preserve, outcome)
    }
    fn resume_entrypoint(&self) -> Option<&'static str> {
        Some("cli")
    }
    fn resume_command(&self, session_id: &str, fork: bool) -> Option<String> {
        if fork || !super::claude_family::is_session_id(session_id) {
            return None;
        }
        conversation_dirs()
            .iter()
            .any(|root| is_cli(root) && root.join(format!("{session_id}.db")).is_file()
                && summaries::read(&summaries::path(root)).is_ok_and(|index| !index.get(session_id).is_some_and(|summary| summary.child)))
            .then(|| {
                format!(
                    "{} --conversation {}",
                    super::shell_quote("agy"),
                    super::shell_quote(session_id)
                )
            })
    }
}
