//! 只清理已核验的 Qoder 初始化日志或无对话的状态目录。
use super::{desktop, load_catalog, QoderSource};
use crate::agents::{
    assemble_catalog, claude_family::{is_safe_name, is_session_id},
    deletion::{self, EmptySessionCleanup, EmptySessionPreview, EmptySessionPreviewTarget, EmptySessionTarget, Outcome, PreserveUsage, TrashPlan},
    present, scanning::open_jsonl_diagnosed, search::SessionRef, verify_within_root, TargetKind,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, Metadata};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

mod state;

const MIN_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_INIT_BYTES: u64 = 64 * 1024;
const NO_LONGER_EMPTY: &str = "无法确认会话仍为空，已保留";
const STATE_REVISION_PREFIX: &str = "state:";

struct VerifiedEmpty {
    path: PathBuf,
    revision: String,
    reason: &'static str,
    size_bytes: u64,
    modified_secs: i64,
}

impl EmptySessionCleanup for QoderSource {
    fn preview(&self) -> Result<EmptySessionPreview, String> {
        let base = self.projects_dir();
        if !present(&base)? {
            return Ok(EmptySessionPreview { catalog: assemble_catalog(Vec::new()), targets: Vec::new() });
        }
        let protected = desktop::protected_sessions(self.desktop_db.as_deref())?;
        // 归组仍需完整目录：同一编码项目的正文会话可能提供权威路径。
        let mut catalog = load_catalog(&self.root, None, true, &|| false)?;
        let mut targets = Vec::new();
        let now = SystemTime::now();
        let mut warnings = Vec::new();
        catalog.sessions.retain_mut(|meta| {
            // 与会话列表使用同样的判空规则；清理资格还取决于源数据能否完整核验。
            if !meta.is_empty() { return false; }
            if meta.subagent.is_some() || meta.user_count != 0 || meta.assistant_count != 0
                || protected.contains(&meta.session_id)
                || meta.size_bytes.is_some_and(|bytes| bytes == 0 || bytes > MAX_INIT_BYTES) {
                return true;
            }
            let session = SessionRef::from(&*meta);
            match evidence(&base, &session, now) {
                Ok(Some(verified)) => {
                    meta.size_bytes = Some(verified.size_bytes);
                    targets.push(EmptySessionPreviewTarget {
                        target: EmptySessionTarget { session, revision: verified.revision },
                        reason: verified.reason,
                        modified_at: crate::agents::ms_to_iso(verified.modified_secs.saturating_mul(1000)),
                    });
                }
                Ok(None) => {}
                Err(error) => warnings.push(error),
            }
            true
        });
        catalog.warnings.extend(warnings);
        Ok(EmptySessionPreview { catalog, targets })
    }

    fn delete(
        &self,
        targets: &[EmptySessionTarget],
        preserve: &mut dyn PreserveUsage,
        outcome: &mut Outcome<'_>,
    ) -> Result<(), String> {
        if targets.is_empty() { return Ok(()); }
        let base = self.projects_dir();
        let db = self.desktop_db.as_deref();
        let protected = desktop::protected_sessions(db)?;
        let sessions: Vec<_> = targets.iter().map(|target| target.session.clone()).collect();
        let revisions: HashMap<_, _> = targets.iter().map(|target| (&target.session, &target.revision)).collect();
        deletion::trash_checked(&sessions, |session| {
            if protected.contains(&session.session_id) { return Err(NO_LONGER_EMPTY.into()); }
            let verified = recheck(&base, session, revisions[session])?;
            let mut plan = TrashPlan::default();
            plan.add_session(session.session_id.clone(), verified.path);
            Ok(plan)
        }, || {
            let protected = desktop::protected_sessions(db)?;
            let base = &base;
            let revisions = &revisions;
            Ok(move |session: &SessionRef| {
                if protected.contains(&session.session_id) {
                    return Err(NO_LONGER_EMPTY.into());
                }
                // 用量只核对日志版本，状态文件和新出现的同名正文也要在移动前再确认。
                let revision = revisions[session];
                let state_exists = present(&base.join(&session.project_dir).join(&session.session_id))?;
                if revision.starts_with(STATE_REVISION_PREFIX) || state_exists {
                    recheck(base, session, revision)?;
                }
                Ok(())
            })
        }, preserve, outcome)
    }
}

fn recheck(base: &Path, session: &SessionRef, revision: &str) -> Result<VerifiedEmpty, String> {
    let verified = evidence(base, session, SystemTime::now())?.ok_or(NO_LONGER_EMPTY)?;
    if verified.revision != revision {
        return Err("会话在预览后已变化，请重新扫描后再清理".into());
    }
    Ok(verified)
}

fn evidence(base: &Path, session: &SessionRef, now: SystemTime) -> Result<Option<VerifiedEmpty>, String> {
    if !is_safe_name(&session.project_dir) || session.project_dir.starts_with('.') || !is_session_id(&session.session_id) {
        return Ok(None);
    }
    let project = verify_within_root(base, &base.join(&session.project_dir), TargetKind::Dir)?;
    let log = project.join(format!("{}.jsonl", session.session_id));
    let state = project.join(&session.session_id);
    if present(&state)? {
        if present(&log)? { return Ok(None); }
        let verified = state::evidence(&state, &session.session_id, now)?;
        // 扫描失败或悬空链接不是「没有对话」，并复核扫描期间没有新增正文。
        return if present(&log)? { Ok(None) } else { Ok(verified) };
    }
    if !present(&log)? { return Ok(None); }
    let path = verify_within_root(&project, &log, TargetKind::File)?;
    let Some((meta, bytes)) = read_small_file(&path, now)? else { return Ok(None) };
    if present(&state)? || !initialization_only(&bytes, &session.session_id) {
        return Ok(None);
    }
    let mut digest = Sha256::new();
    fingerprint(&mut digest, &path, &meta, &bytes);
    Ok(Some(VerifiedEmpty {
        path, revision: format!("log:{:x}", digest.finalize()), reason: "仅有初始化记录",
        size_bytes: meta.len(), modified_secs: meta.mtime(),
    }))
}

/// 读取完整小文件，确保文件身份和内容在同一次读取中一致。
fn read_small_file(path: &Path, now: SystemTime) -> Result<Option<(Metadata, Vec<u8>)>, String> {
    let before = fs::symlink_metadata(path).map_err(|err| format!("无法复核 Qoder 空会话文件 {path:?}：{err}"))?;
    if !before.is_file() || before.nlink() != 1 || before.len() > MAX_INIT_BYTES || !old_enough(&before, now) {
        return Ok(None);
    }
    let file = open_jsonl_diagnosed(path, "qoder_empty_session")?;
    let error = |err: std::io::Error| format!("无法复核 Qoder 空会话文件 {path:?}：{err}");
    let meta = file.metadata().map_err(error)?;
    let version = stamp(&before);
    if version != stamp(&meta) { return Ok(None); }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    (&file).take(MAX_INIT_BYTES + 1).read_to_end(&mut bytes).map_err(error)?;
    let after = fs::symlink_metadata(path).map_err(error)?;
    if !after.is_file() || after.nlink() != 1 || version != stamp(&after) || bytes.len() as u64 != meta.len() {
        return Ok(None);
    }
    Ok(Some((meta, bytes)))
}

fn old_enough(meta: &Metadata, now: SystemTime) -> bool {
    meta.modified().is_ok_and(|time| now.duration_since(time).is_ok_and(|age| age >= MIN_AGE))
}

fn fingerprint(digest: &mut Sha256, path: &Path, meta: &Metadata, bytes: &[u8]) {
    let path = path.as_os_str().as_encoded_bytes();
    digest.update((path.len() as u64).to_le_bytes());
    digest.update(path);
    for value in stamp(meta) { digest.update(value.to_le_bytes()); }
    digest.update(bytes);
}

fn stamp(meta: &Metadata) -> [u64; 7] {
    [meta.dev(), meta.ino(), meta.len(), meta.mtime() as u64, meta.mtime_nsec() as u64,
        meta.ctime() as u64, meta.ctime_nsec() as u64]
}

// 不认识的事件、字段或非空叶节点不能当作初始化元数据丢弃。
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", rename_all_fields = "camelCase", deny_unknown_fields)]
enum InitRecord {
    ActiveLeaf {
        session_id: String,
        explicit: bool,
        #[serde(rename = "leafUuid")]
        _leaf_uuid: (),
        #[serde(rename = "timestamp")]
        _timestamp: u64,
    },
    RuntimeConfig {
        session_id: String,
        #[serde(rename = "timestamp")]
        _timestamp: u64,
        #[serde(rename = "model")]
        _model: String,
        #[serde(rename = "contextWindow")]
        _context_window: Option<u64>,
        #[serde(rename = "generation")]
        _generation: Option<u64>,
        #[serde(rename = "reasoningEffort")]
        _reasoning_effort: Option<String>,
    },
}

fn initialization_only(bytes: &[u8], id: &str) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else { return false; };
    let mut initialized = false;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        match serde_json::from_str::<InitRecord>(line) {
            Ok(InitRecord::ActiveLeaf { session_id, explicit: true, .. }) if !initialized && session_id == id => initialized = true,
            Ok(InitRecord::RuntimeConfig { session_id, .. }) if initialized && session_id == id => {}
            _ => return false,
        }
    }
    initialized
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::{deletion::Unchanged, qoder::editions_in};
    use serde_json::json;

    fn initial(id: &str) -> String {
        format!("{}\n", json!({"type":"active-leaf", "sessionId":id, "leafUuid":null, "explicit":true, "timestamp":123}))
    }

    fn write_old(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = fs::File::create(path).unwrap();
        std::io::Write::write_all(&mut file, text.as_bytes()).unwrap();
        file.set_modified(SystemTime::now() - MIN_AGE * 2).unwrap();
    }

    fn log(source: &QoderSource, id: &str) -> PathBuf {
        source.projects_dir().join("project").join(format!("{id}.jsonl"))
    }

    fn desktop_fixture(source: &QoderSource) -> rusqlite::Connection {
        let db = source.desktop_db.as_ref().unwrap();
        fs::create_dir_all(db.parent().unwrap()).unwrap();
        let conn = rusqlite::Connection::open(db).unwrap();
        conn.execute_batch("PRAGMA journal_mode=WAL;
            CREATE TABLE chat_sessions(session_id TEXT, origin_session_id TEXT, owner_session_id TEXT);
            CREATE TABLE chat_session_messages(session_id TEXT);").unwrap();
        conn
    }

    #[test]
    fn qoder_empty_preview_requires_old_initialization_only_and_excludes_desktop_links() {
        let tmp = tempfile::tempdir().unwrap();
        let [source, cn] = editions_in(tmp.path(), Some(tmp.path()));
        for id in ["a111", "b222", "c333", "d444", "e555", "f666", "aa00", "bb00"] {
            write_old(&log(&source, id), &initial(id));
        }
        write_old(&log(&cn, "a111"), &initial("a111"));
        write_old(&log(&source, "b222"), &format!("{}{}\n", initial("b222"),
            json!({"type":"runtime-config","sessionId":"b222","timestamp":124,"model":"fixture","contextWindow":null})));
        write_old(&log(&source, "c333"), &format!("{}{{\"type\":\"attachment\"}}\n", initial("c333")));
        write_old(&log(&source, "bb00"), &format!("{}{{broken\n", initial("bb00")));
        fs::create_dir(source.projects_dir().join("project/d444")).unwrap();
        fs::create_dir(source.projects_dir().join("project/cc00")).unwrap();
        fs::write(log(&source, "dd00"), initial("dd00")).unwrap();
        write_old(&log(&source, "ee00"), &initial("a111"));
        write_old(&log(&source, "ff00"), &initial("ff00").replace("null", "\"event-id\""));
        write_old(&log(&source, "cc11"), &format!("{}{}\n", initial("cc11"),
            json!({"type":"user","sessionId":"cc11","message":{"content":"Keep my conversation"}})));
        write_old(&log(&source, "cc22"), &format!("{}{}\n", initial("cc22"),
            json!({"type":"assistant","sessionId":"cc22","message":{"content":[{"type":"tool_use","name":"Read","id":"call"}]}})));
        let desktop = desktop_fixture(&source);
        desktop.execute_batch("INSERT INTO chat_sessions VALUES ('e555', 'f666', NULL);
            INSERT INTO chat_session_messages VALUES ('aa00');").unwrap();

        let preview = source.preview().unwrap();
        let mut ids: Vec<_> = preview.targets.iter().map(|item| item.target.session.session_id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["a111", "b222"]);
        assert!(!preview.catalog.sessions.iter().any(|meta| meta.session_id == "cc11"));
        assert!(preview.catalog.sessions.iter().any(|meta| meta.session_id == "cc22"));
        assert!(!preview.catalog.warnings.is_empty());
        let cn = cn.preview().unwrap();
        assert_eq!(cn.targets.len(), 1);
        assert_eq!(cn.targets[0].target.session.session_id, "a111");
        let candidate = preview.targets.iter().find(|item| item.target.session.session_id == "a111").unwrap();
        assert_ne!(cn.targets[0].target.revision, candidate.target.revision);
        assert_eq!(candidate.reason, "仅有初始化记录");
        let observed = fs::metadata(log(&source, "a111")).unwrap();
        assert_eq!(candidate.modified_at, crate::agents::ms_to_iso(observed.mtime() * 1000));
    }

    fn state(source: &QoderSource, id: &str) -> PathBuf {
        source.projects_dir().join("project").join(id)
    }

    fn mark_directory_old(path: &Path) {
        fs::File::open(path).unwrap().set_modified(SystemTime::now() - MIN_AGE * 2).unwrap();
    }

    fn state_record(id: &str) -> serde_json::Value {
        json!({"sessionId":id, "revision":1, "createdAt":"2026-11-17T00:00:00.000Z",
            "updatedAt":"2026-11-17T00:00:00.000Z", "data":{}, "items":{}, "workspaceDirectories":["/work/fixture"]})
    }

    #[test]
    fn qoder_empty_preview_accepts_known_state_and_retains_ambiguous_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let [source, _] = editions_in(tmp.path(), Some(tmp.path()));
        let known = state(&source, "aaaa");
        let compression = state(&source, "bbbb");
        let empty = state(&source, "cccc");
        let mut nonempty = state_record("dddd");
        nonempty["items"] = json!({"saved":"must remain"});
        write_old(&known.join("state.json"), &state_record("aaaa").to_string());
        write_old(&compression.join("compression-v2/state.json"), &json!({"version":2,
            "state":{"replacementDecisions":{},"seenFunctionResponseIds":["call_01"]}}).to_string());
        write_old(&state(&source, "dddd").join("state.json"), &nonempty.to_string());
        write_old(&state(&source, "eeee").join("subagents/agent-fixture.jsonl"), r#"{"type":"assistant","message":{"content":"Keep me"}}"#);
        write_old(&state(&source, "ffff").join("state.json"), &state_record("wrong-session").to_string());
        write_old(&state(&source, "a111").join("attachment.txt"), "Keep unknown files");
        fs::create_dir_all(&empty).unwrap();
        fs::create_dir_all(state(&source, "b222")).unwrap(); // Recent.
        fs::create_dir_all(state(&source, "c333")).unwrap();
        std::os::unix::fs::symlink(known.join("state.json"), state(&source, "c333").join("state.json")).unwrap();
        fs::create_dir_all(state(&source, "d444")).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("missing"), log(&source, "d444")).unwrap();
        fs::create_dir_all(state(&source, "e555")).unwrap();
        for dir in [&known, &compression.join("compression-v2"), &compression, &empty] {
            mark_directory_old(dir);
        }
        for id in ["dddd", "eeee", "ffff", "a111", "c333", "d444", "e555"] { mark_directory_old(&state(&source, id)); }
        desktop_fixture(&source).execute("INSERT INTO chat_sessions VALUES ('e555', NULL, NULL)", []).unwrap();

        let preview = source.preview().unwrap();
        let mut ids: Vec<_> = preview.targets.iter().map(|item| item.target.session.session_id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["aaaa", "bbbb", "cccc"]);
        assert!(preview.catalog.sessions.iter().any(|meta| meta.session_id == "dddd" && !meta.has_transcript));
        assert!(preview.targets.iter().all(|item| item.reason == "没有对话日志，仅有状态目录"));
    }

    #[test]
    fn qoder_empty_delete_validates_only_confirmed_state_and_preserves_new_data() {
        let tmp = tempfile::tempdir().unwrap();
        let [source, _] = editions_in(tmp.path(), Some(tmp.path()));
        let ready = state(&source, "aaaa");
        let gaining_log = state(&source, "bbbb");
        let changing_state = state(&source, "cccc");
        for (id, dir) in [("aaaa", &ready), ("bbbb", &gaining_log), ("cccc", &changing_state)] {
            write_old(&dir.join("state.json"), &state_record(id).to_string());
            mark_directory_old(dir);
        }
        let targets: Vec<_> = source.preview().unwrap().targets.into_iter().map(|item| item.target).collect();
        assert_eq!(targets.len(), 3);

        struct Capture(Vec<PathBuf>);
        impl PreserveUsage for Capture {
            fn save(&mut self, targets: &[PathBuf]) -> Result<Unchanged, String> {
                let [path] = targets else { panic!("Unexpected state deletion scope") };
                self.0.push(path.clone());
                match path.file_name().unwrap().to_str().unwrap() {
                    "aaaa" => Err("Fixture stops before sending the directory to the trash".into()),
                    "bbbb" => {
                        fs::write(path.with_extension("jsonl"), r#"{"type":"user","message":{"content":"New message"}}"#).unwrap();
                        Ok(Box::new(|| Ok(())))
                    }
                    "cccc" => {
                        let path = path.join("state.json");
                        let mut state = state_record("cccc");
                        state["revision"] = json!(2);
                        write_old(&path, &state.to_string());
                        Ok(Box::new(|| Ok(())))
                    }
                    _ => panic!("Unexpected state directory"),
                }
            }
        }
        let refs: Vec<_> = targets.iter().map(|target| target.session.clone()).collect();
        let mut outcome = Outcome::new(&refs, &|_| {});
        let mut capture = Capture(Vec::new());
        source.delete(&targets, &mut capture, &mut outcome).unwrap();
        let result = outcome.finish();
        assert_eq!(capture.0.len(), 3);
        assert!(capture.0.contains(&ready.canonicalize().unwrap()));
        assert!(result.removed.is_empty());
        assert_eq!(result.failures.len(), 3);
        assert!(result.failures.iter().any(|f| f.session.session_id == "bbbb" && f.error == NO_LONGER_EMPTY));
        assert!(result.failures.iter().any(|f| f.session.session_id == "cccc" && f.error.contains("预览后已变化")));
        assert!(log(&source, "bbbb").is_file());
        assert!(ready.is_dir() && gaining_log.is_dir() && changing_state.is_dir());
    }

    #[test]
    fn qoder_empty_delete_rechecks_preview_and_protects_new_desktop_records_before_trash() {
        let tmp = tempfile::tempdir().unwrap();
        let [source, _] = editions_in(tmp.path(), Some(tmp.path()));
        let db = desktop_fixture(&source);
        for id in ["a111", "b222", "c333", "d444"] { write_old(&log(&source, id), &initial(id)); }
        let targets: Vec<_> = source.preview().unwrap().targets.into_iter().map(|item| item.target).collect();
        assert_eq!(targets.len(), 4);
        write_old(&log(&source, "a111"), &format!("{}{{\"type\":\"user\"}}\n", initial("a111")));
        write_old(&log(&source, "b222"), &initial("b222").replace("123", "124"));
        fs::create_dir(source.projects_dir().join("project/c333")).unwrap();

        struct DesktopWrite(rusqlite::Connection, Vec<PathBuf>);
        impl PreserveUsage for DesktopWrite {
            fn save(&mut self, targets: &[PathBuf]) -> Result<Unchanged, String> {
                self.1.extend_from_slice(targets);
                self.0.execute("INSERT INTO chat_sessions VALUES ('d444', NULL, NULL)", []).unwrap();
                Ok(Box::new(|| Ok(())))
            }
        }
        let refs: Vec<_> = targets.iter().map(|target| target.session.clone()).collect();
        let mut outcome = Outcome::new(&refs, &|_| {});
        let mut capture = DesktopWrite(db, Vec::new());
        source.delete(&targets, &mut capture, &mut outcome).unwrap();
        let result = outcome.finish();
        assert_eq!(capture.1, [log(&source, "d444").canonicalize().unwrap()]);
        assert!(result.removed.is_empty());
        assert_eq!(result.failures.len(), 4);
        assert!(result.failures.iter().any(|f| f.session.session_id == "b222" && f.error.contains("预览后已变化")));
        assert!(refs.iter().all(|r| log(&source, &r.session_id).exists()));
    }
}
