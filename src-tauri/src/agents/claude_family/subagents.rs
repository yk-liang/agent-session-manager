use super::{is_session_id, FamilyOptions, SessionMeta};
use crate::agents::deletion::TrashPlan;
use crate::agents::{self, lineage::{Lineage, Node}, SessionLocation, TargetKind};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub(super) struct Child {
    pub id: String,
    pub log: PathBuf,
    root_id: String,
    parent: Parent,
    description: Option<String>,
    tool_use_id: Option<String>,
    spawn_depth: Option<u64>,
    declared_parent: Option<Value>,
    missing_sidecar: bool,
}

#[derive(PartialEq, Eq)]
enum Parent {
    Root,
    Child(String),
    Unknown,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Metadata {
    description: Option<String>,
    tool_use_id: Option<String>,
    spawn_depth: Option<u64>,
    parent_agent_id: Option<Value>,
}

fn valid_agent_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn child_id(root: &str, id: &str) -> String {
    format!("subagent:{root}:{id}")
}

pub(super) fn child_identity(session_id: &str) -> Option<(&str, &str)> {
    let (root, id) = session_id.strip_prefix("subagent:")?.split_once(':')?;
    (is_session_id(root) && valid_agent_id(id)).then_some((root, id))
}

pub(super) fn child_log(project: &Path, root: &str, id: &str) -> PathBuf {
    project.join(root).join("subagents").join(format!("agent-{id}.jsonl"))
}

/// 子会话的 ID 带根会话前缀，展示时只用 Agent 记录的原始 ID。
fn display_id(id: &str) -> &str {
    child_identity(id).map_or(id, |(_, id)| id)
}

/// 根会话目录下的全部子会话摘要。嵌套子会话的父会话都在同一组内，关系按整组解析。
pub(super) fn group(
    project: &Path,
    root: Option<&SessionMeta>,
    root_id: &str,
    opts: FamilyOptions,
    summary: impl Fn(&Path) -> Result<(SessionMeta, Vec<String>), String>,
    warnings: &mut Vec<String>,
) -> Vec<(Child, SessionMeta)> {
    let mut members = Vec::new();
    for child in children(project, root_id, opts, warnings) {
        match summary(&child.log) {
            Ok((mut meta, ws)) => {
                warnings.extend(ws);
                meta.session_id = child.session_id();
                members.push((child, meta));
            }
            Err(error) => warnings.push(error),
        }
    }
    let root = root.map(|meta| Node::new(meta.location(), None));
    let lineage = Lineage::new(root.into_iter().chain(members.iter().map(|(child, meta)| child.node(Some(meta.location())))));
    for (child, meta) in &mut members {
        child.relate(meta, &lineage);
    }
    members
}

impl Child {
    fn session_id(&self) -> String {
        child_id(&self.root_id, &self.id)
    }

    fn node(&self, location: Option<SessionLocation>) -> Node {
        let parent = match &self.parent {
            Parent::Root => Some(self.root_id.clone()),
            Parent::Child(id) => Some(child_id(&self.root_id, id)),
            Parent::Unknown => None,
        };
        Node { id: self.session_id(), location, parents: parent.into_iter().collect(), child: true }
    }

    fn relate(&self, meta: &mut SessionMeta, lineage: &Lineage) {
        meta.subagent = lineage.subagent(&meta.session_id).map(|mut relation| {
            relation.id = Some(self.id.clone());
            relation.parent_id = relation.parent_id.map(|id| display_id(&id).to_owned());
            relation
        });
        if meta.title.is_none() {
            meta.title.clone_from(&self.description);
        }
    }

    fn verify(&self, project: &Path) -> Result<(PathBuf, Option<PathBuf>), String> {
        let log = agents::verify_within_root(project, &self.log, TargetKind::File)?;
        let reader = BufReader::new(agents::open_jsonl(&log).map_err(|error| error.to_string())?);
        let mut confirmed = false;
        for line in reader.lines() {
            let line = line.map_err(|error| format!("无法读取子会话 {log:?}：{error}"))?;
            if line.trim().is_empty() {
                continue;
            }
            let row: serde_json::Map<String, Value> = serde_json::from_str(&line)
                .map_err(|_| format!("{log:?} 含无法解析的行，无法完成身份复核"))?;
            let agent = row.get("agentId").and_then(Value::as_str);
            let session = row.get("sessionId").and_then(Value::as_str);
            if agent.is_some_and(|id| id != self.id)
                || session.is_some_and(|id| id != self.root_id && id != self.id)
            {
                return Err(format!("子会话 {log:?} 内记录身份不符，已中止删除"));
            }
            confirmed |= agent == Some(self.id.as_str()) || session == Some(self.root_id.as_str()) || session == Some(self.id.as_str());
        }
        if !confirmed {
            return Err(format!("子会话 {log:?} 缺少身份记录，已中止删除"));
        }
        let sidecar = sidecar(&self.log);
        let sidecar = agents::present(&sidecar)?
            .then(|| agents::verify_within_root(project, &sidecar, TargetKind::File))
            .transpose()?;
        Ok((log, sidecar))
    }
}

fn child_logs(project: &Path, root_id: &str, warnings: &mut Vec<String>) -> Vec<(String, PathBuf)> {
    let state = project.join(root_id);
    let dir = state.join("subagents");
    if !state.symlink_metadata().is_ok_and(|meta| meta.is_dir())
        || !dir.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        return Vec::new();
    }
    let mut logs: Vec<_> = agents::read_dir_warned(&dir, warnings).into_iter()
        .filter_map(|entry| {
            if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
                return None;
            }
            let log = entry.path();
            let id = log.file_name()?.to_str()?.strip_suffix(".jsonl")?.strip_prefix("agent-")?;
            valid_agent_id(id).then(|| (id.to_owned(), log.clone()))
        })
        .collect();
    logs.sort();
    logs
}

fn sidecar(log: &Path) -> PathBuf {
    log.with_extension("meta.json")
}

fn children(project: &Path, root_id: &str, opts: FamilyOptions, warnings: &mut Vec<String>) -> Vec<Child> {
    let mut children: Vec<_> = child_logs(project, root_id, warnings).into_iter()
        .map(|(id, log)| {
            let (parent, mut metadata, missing_sidecar) = match read_metadata(&sidecar(&log)) {
                Ok(None) => (Parent::Root, None, true),
                Ok(Some(meta)) => {
                    let parent = if meta.spawn_depth.is_some_and(|depth| depth > 1) { Parent::Unknown } else { Parent::Root };
                    (parent, Some(meta), false)
                }
                Err(error) => {
                    warnings.push(error);
                    (Parent::Unknown, None, false)
                }
            };
            // 仅 Claude Code 使用显式字段；类型不匹配也不应悄悄回退到猜测。
            let declared_parent = if opts.use_explicit_subagent_parent {
                metadata.as_mut().and_then(|meta| meta.parent_agent_id.take())
            } else {
                None
            };
            Child {
                id,
                root_id: root_id.to_owned(),
                parent: if declared_parent.is_some() { Parent::Unknown } else { parent },
                description: metadata.as_ref().and_then(|meta| meta.description.clone()).filter(|text| !text.trim().is_empty()),
                spawn_depth: metadata.as_ref().and_then(|meta| meta.spawn_depth),
                tool_use_id: metadata.and_then(|meta| meta.tool_use_id).filter(|text| !text.trim().is_empty()),
                declared_parent,
                log,
                missing_sidecar,
            }
        })
        .collect();
    resolve_nested(&mut children, warnings);
    children
}

fn read_metadata(path: &Path) -> Result<Option<Metadata>, String> {
    if !agents::present(path)? {
        return Ok(None);
    }
    agents::open_jsonl(path).map_err(|error| error.to_string())
        .and_then(|file| serde_json::from_reader(file).map_err(|error| error.to_string()))
        .map(Some)
        .map_err(|error| format!("无法读取子会话元数据 {path:?}：{error}"))
}

fn resolve_nested(children: &mut [Child], warnings: &mut Vec<String>) {
    if children.len() < 2 || !children.iter().any(|child| child.parent == Parent::Unknown || child.missing_sidecar) {
        return;
    }
    let depths: HashMap<_, _> = children.iter().map(|child| (child.id.clone(), child.spawn_depth)).collect();
    let mut callers = HashMap::<String, Vec<String>>::new();
    let mut spawn_callers = HashSet::new();
    for child in children.iter() {
        match cached_spawn_calls(&child.log) {
            Ok((calls, warning)) => {
                warnings.extend(warning);
                if !calls.is_empty() {
                    spawn_callers.insert(child.id.clone());
                }
                for call in calls {
                    callers.entry(call).or_default().push(child.id.clone());
                }
            }
            Err(error) => warnings.push(error),
        }
    }
    for child in children.iter_mut() {
        let matches = child.tool_use_id.as_ref().and_then(|id| callers.get(id)).map(Vec::as_slice).unwrap_or_default();
        if let Some(value) = &child.declared_parent {
            // 只在同一根目录枚举出的普通子日志中找父会话；Lineage 统一拒绝环路。
            let Some(parent) = value.as_str().filter(|id| valid_agent_id(id) && *id != child.id) else { continue };
            let Some(parent_depth) = depths.get(parent) else { continue };
            if child.spawn_depth.is_some_and(|depth| {
                depth <= 1 || parent_depth.is_some_and(|parent| parent.checked_add(1) != Some(depth))
            }) {
                continue;
            }
            // 分叉日志可复制调用；只要显式父会话也持有该调用，副本不构成冲突。
            if !matches.iter().any(|id| id == parent) && matches.iter().any(|id| id != &child.id) {
                continue;
            }
            child.parent = Parent::Child(parent.to_owned());
            continue;
        }
        if child.missing_sidecar && spawn_callers.iter().any(|id| id != &child.id) {
            child.parent = Parent::Unknown;
        }
        if child.parent != Parent::Unknown {
            continue;
        }
        if let [parent] = matches {
            if parent != &child.id {
                child.parent = Parent::Child(parent.clone());
            }
        }
    }
}

type SpawnCalls = (HashSet<String>, Option<String>);

fn cached_spawn_calls(path: &Path) -> Result<SpawnCalls, String> {
    static CACHE: OnceLock<agents::catalog_cache::FileCache<SpawnCalls>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| agents::catalog_cache::FileCache::new(1024));
    cache.load("family-spawn-calls", &[path.to_path_buf()], || {
        let file = agents::open_jsonl(path).map_err(|error| format!("无法读取子会话 {path:?}：{error}"))?;
        let mut calls = HashSet::new();
        let warning = agents::scanning::read_jsonl_checked(BufReader::new(file), path, "subagent_relationship", |event| {
            for part in event["message"]["content"].as_array().into_iter().flatten() {
                if part["type"] == "tool_use" && matches!(part["name"].as_str(), Some("Agent" | "Task" | "agent" | "subagent")) {
                    if let Some(id) = part["id"].as_str() {
                        calls.insert(id.to_owned());
                    }
                }
            }
        })?;
        Ok((calls, warning))
    }, |(_, warning)| warning.is_none())
}

/// 删除范围必须基于完整读取的子会话目录。
fn complete_children(project: &Path, root_id: &str, opts: FamilyOptions) -> Result<Vec<Child>, String> {
    let mut warnings = Vec::new();
    let children = children(project, root_id, opts, &mut warnings);
    if warnings.is_empty() { Ok(children) } else { Err(warnings.join("；")) }
}

/// 根会话的状态目录整体移入废纸篓前，逐个复核其中子会话日志的身份。
pub(super) fn verified_logs(project: &Path, root_id: &str, opts: FamilyOptions) -> Result<Vec<(String, PathBuf)>, String> {
    complete_children(project, root_id, opts)?.iter()
        .map(|child| child.verify(project).map(|(log, _)| (child.session_id(), log)))
        .collect()
}

pub(super) fn trash_plan(project: &Path, root_id: &str, id: &str, opts: FamilyOptions) -> Result<TrashPlan, String> {
    let group = complete_children(project, root_id, opts)?;
    if group.iter().any(|child| child.parent == Parent::Unknown) {
        return Err("无法确认项目内嵌套子会话的父子关系，已中止删除".into());
    }
    let members: HashMap<_, _> = group.iter().map(|child| (child.session_id(), child)).collect();
    let lineage = Lineage::new(group.iter().map(|child| child.node(None)));
    let target = child_id(root_id, id);
    let mut plan = TrashPlan::default();
    for session_id in lineage.subtree(&target)? {
        let (log, sidecar) = members[session_id].verify(project)?;
        plan.add_session(session_id.to_owned(), log);
        plan.targets.extend(sidecar);
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::claude_family::{catalog, read_session};
    use serde_json::json;
    use std::fs;

    fn fixture_log(project: &Path, root: &str, id: &str, meta: Value, calls: &[&str]) {
        let path = child_log(project, root, id);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut content = vec![json!({"type":"text","text":"Fixture response"})];
        content.extend(calls.iter().map(|call| json!({"type":"tool_use","name":"Agent","id":call})));
        fs::write(&path, format!("{}\n", json!({"type":"assistant", "sessionId":root, "agentId":id,
            "version":"2.1.233", "message":{"content":content}}))).unwrap();
        fs::write(sidecar(&path), meta.to_string()).unwrap();
    }

    #[test]
    fn claude_explicit_parent_resolves_fork_with_inherited_call_without_changing_qoder() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        fixture_log(&project, "aaaa", "worker", json!({"spawnDepth":1}), &["call_fork", "call_legacy"]);
        fixture_log(&project, "aaaa", "fork", json!({"isFork":true,"spawnDepth":2,"parentAgentId":"worker","toolUseId":"call_fork"}), &["call_fork"]);
        fixture_log(&project, "aaaa", "legacy", json!({"spawnDepth":2,"toolUseId":"call_legacy"}), &[]);
        fixture_log(&project, "aaaa", "peer", json!({"spawnDepth":1}), &[]);
        fs::write(project.join("aaaa.jsonl"), r#"{"type":"user","sessionId":"aaaa","message":{"content":"Root task"}}"#).unwrap();

        for (opts, expected) in [(FamilyOptions::CLAUDE, Some("worker")), (FamilyOptions::QODER, None)] {
            let catalog = catalog(tmp.path(), opts, false, &|| false).unwrap();
            let row = catalog.sessions.iter().find(|meta| meta.session_id == "subagent:aaaa:fork").unwrap();
            let relation = row.subagent.as_ref().unwrap();
            assert_eq!(relation.parent_id.as_deref(), expected);
            assert_eq!(relation.orphan, expected.is_none());
            let detail = read_session(tmp.path(), "project", &row.session_id, opts).unwrap();
            assert_eq!(detail.meta.subagent, row.subagent);
            let legacy = catalog.sessions.iter().find(|meta| meta.session_id == "subagent:aaaa:legacy").unwrap();
            assert_eq!(legacy.subagent.as_ref().unwrap().parent_id.as_deref(), Some("worker"));
        }

        let plan = trash_plan(&project, "aaaa", "worker", FamilyOptions::CLAUDE).unwrap();
        assert_eq!(plan.sessions.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            ["subagent:aaaa:worker", "subagent:aaaa:fork", "subagent:aaaa:legacy"]);
        assert!(plan.targets.iter().all(|path| path.parent().is_some_and(|dir| dir.ends_with("aaaa/subagents"))));
        assert!(trash_plan(&project, "aaaa", "worker", FamilyOptions::QODER).is_err());
    }

    #[test]
    fn claude_invalid_or_conflicting_explicit_parent_stays_orphan_without_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        fixture_log(&project, "aaaa", "worker", json!({"spawnDepth":1}), &["call_legacy"]);
        fixture_log(&project, "aaaa", "peer", json!({"spawnDepth":1}), &[]);
        fixture_log(&project, "bbbb", "cross-root", json!({"spawnDepth":1}), &[]);
        for (id, parent, depth) in [
            ("different-caller", json!("peer"), 2),
            ("self", json!("self"), 2),
            ("outside-root", json!("cross-root"), 2),
            ("illegal-id", json!("../worker"), 2),
            ("invalid-type", json!(42), 2),
            ("depth-mismatch", json!("worker"), 3),
        ] {
            fixture_log(&project, "aaaa", id, json!({"spawnDepth":depth,"parentAgentId":parent,"toolUseId":"call_legacy"}), &[]);
            let detail = read_session(tmp.path(), "project", &child_id("aaaa", id), FamilyOptions::CLAUDE).unwrap();
            let relation = detail.meta.subagent.unwrap();
            assert!(relation.orphan && relation.parent.is_none(), "{id}");
        }
        let error = trash_plan(&project, "aaaa", "worker", FamilyOptions::CLAUDE).unwrap_err();
        assert!(error.contains("无法确认项目内嵌套子会话的父子关系"), "{error}");
    }

    #[test]
    fn claude_explicit_parent_cycle_is_unlinked_and_cannot_be_deleted_as_a_subtree() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        for (id, parent) in [("a", "b"), ("b", "a")] {
            fixture_log(&project, "aaaa", id, json!({"parentAgentId":parent}), &[]);
        }
        for id in ["a", "b"] {
            let detail = read_session(tmp.path(), "project", &child_id("aaaa", id), FamilyOptions::CLAUDE).unwrap();
            let relation = detail.meta.subagent.unwrap();
            assert!(relation.orphan && relation.parent.is_none(), "{id}");
            let error = trash_plan(&project, "aaaa", id, FamilyOptions::CLAUDE).unwrap_err();
            assert!(error.contains("父子关系存在冲突"), "{error}");
        }
    }

    #[test]
    fn actual_claude_fork_parent_if_requested() {
        let Some(path) = std::env::var_os("ASM_TEST_CLAUDE_FORK_LOG").map(PathBuf::from) else { return };
        let state = path.parent().unwrap().parent().unwrap();
        let project = state.parent().unwrap();
        let base = project.parent().unwrap();
        let root = state.file_name().unwrap().to_str().unwrap();
        let id = path.file_stem().unwrap().to_str().unwrap().strip_prefix("agent-").unwrap();
        let meta = read_metadata(&sidecar(&path)).unwrap().unwrap();
        let declared = meta.parent_agent_id.as_ref().and_then(Value::as_str).expect("Fixture needs parentAgentId");
        let detail = read_session(base, project.file_name().unwrap().to_str().unwrap(), &child_id(root, id), FamilyOptions::CLAUDE).unwrap();
        let relation = detail.meta.subagent.unwrap();
        assert_eq!(relation.parent_id.as_deref(), Some(declared));
        assert!(!relation.orphan);
        assert_eq!(relation.parent.unwrap().session_id, child_id(root, declared));
    }
}
