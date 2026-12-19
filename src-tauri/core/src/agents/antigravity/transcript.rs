use super::{
    is_cli,
    models::Model,
    proto::Message,
    steps::{self, Content},
    storage::{self, MODEL_RESPONSE, USER_PROMPT},
};
use crate::agents::{context, escape_path_id, ms_to_iso, Fork, ForkKind, SessionDetail, SessionMeta};
use serde_json::{json, Value};
use std::{collections::{BTreeMap, HashMap}, path::Path};

#[derive(Default)]
struct Generations {
    models: BTreeMap<i64, Model>,
    /// 只有最近一次生成请求保留完整系统提示词，较早的记录会被精简。
    system_prompt: Option<String>,
}

fn generations(
    connection: &rusqlite::Connection,
    warnings: &mut Vec<String>,
) -> storage::ReadResult<Generations> {
    let mut stmt = connection.prepare("SELECT idx,data FROM gen_metadata ORDER BY idx")?;
    let mut rows = stmt.query([])?;
    let mut generations = Generations::default();
    while let Some(row) = rows.next()? {
        let index = row.get(0)?;
        let blob: Vec<u8> = row.get(1)?;
        match Message::decode(&blob).and_then(|message| message.message(1)) {
            Ok(request) => {
                let model = Model::generation(&request);
                if model.is_recorded() {
                    generations.models.insert(index, model);
                }
                if let Some(prompt) = request.text(1).filter(|prompt| !prompt.trim().is_empty()) {
                    generations.system_prompt = Some(prompt.to_owned());
                }
            }
            Err(error) => warnings.push(format!("Antigravity 生成记录 {index} 的模型无法读取：{error}")),
        }
    }
    Ok(generations)
}

fn first_text(blocks: &[Value]) -> Option<&str> {
    blocks
        .iter()
        .filter(|block| block["type"] == "text")
        .find_map(|block| block["text"].as_str())
}

fn count_message(meta: &mut SessionMeta, kind: i64, blocks: &[Value]) {
    let text = first_text(blocks);
    match kind {
        USER_PROMPT => {
            meta.user_count += 1;
            if text.is_some() || blocks.iter().any(context::is_attachment) {
                meta.real_user_count += 1;
                if meta.title.is_none() {
                    meta.title = text.map(|text| text.chars().take(160).collect());
                }
            }
        }
        MODEL_RESPONSE => {
            meta.assistant_count += 1;
            meta.assistant_text_count += u32::from(text.is_some());
        }
        _ => {}
    }
}

pub(super) fn read(path: &Path, events: bool) -> Result<SessionDetail, String> {
    storage::read(path, |connection, schema| {
        let session_id = storage::session_id(path)?;
        let wal = crate::agents::scanning::sqlite_wal_path(path);
        let size = storage::database_size(connection)?;
        let (storage::Trajectory { cwd, created, parent, role }, _) = storage::trajectory(connection)?;
        let trajectory_type = storage::trajectory_type(connection)?;
        let fork_source = storage::fork_source(connection, session_id)?;
        let is_subagent = parent.is_some() || role.is_some();
        let is_side_question = trajectory_type == Some(storage::SIDE_QUESTION_TRAJECTORY);
        let fork_step = fork_source.as_ref().map(|source| source.fork_step);
        let fork = (!is_subagent && (is_side_question || fork_source.is_some())).then(|| Fork {
            kind: if is_side_question { ForkKind::SideQuestion } else { ForkKind::Branch },
            parent_id: fork_source.map(|source| source.parent_id),
        });
        // agy 以 `<会话>/<名称>` 为会话内的后台任务寻址，子智能体在智能体树中的路径沿用这一形式。
        let address = parent.zip(role.as_ref())
            .map_or_else(|| session_id.to_owned(), |(parent, role)| format!("{parent}/{role}"));
        let mut meta = SessionMeta {
            session_id: session_id.into(),
            project_dir: cwd.as_deref().map(escape_path_id).unwrap_or_else(|| "-unknown".into()),
            cwd,
            title: None,
            model: None,
            version: None,
            client: storage::client_id(path).map(str::to_owned),
            git_branch: None,
            entrypoint: Some(if is_cli(path) { "cli" } else { "antigravity" }.into()),
            codex: None,
            fork,
            subagent: None,
            first_ts: created.and_then(ms_to_iso),
            last_ts: None,
            user_count: 0,
            assistant_count: 0,
            real_user_count: 0,
            assistant_text_count: 0,
            size_bytes: Some(size),
            has_transcript: false,
            archived: false,
            stats_pending: false,
            stats_unknown: false,
            can_delete: None,
            source_files: vec![path.to_path_buf(), wal],
        };
        let mut detail_events = Vec::new();
        let mut warnings = Vec::new();
        let Generations { models: generation, system_prompt } = if schema.generations {
            generations(connection, &mut warnings).unwrap_or_else(|error| {
                warnings.push(format!("Antigravity 会话模型无法读取：{error}"));
                Generations::default()
            })
        } else {
            Generations::default()
        };
        if let Some(prompt) = system_prompt.filter(|_| events) {
            detail_events.push(json!({"uuid":format!("{session_id}:system-prompt"),"type":"context",
                "context":{"kind":"instructions","label":"系统提示词"},
                "message":{"role":"system","content":prompt}}));
        }
        let mut names = HashMap::new();
        for model in generation.values() {
            model.remember(&mut names);
        }
        let mut current_model = None;
        let mut latest_model_index = None;
        let mut last_time = None;
        let mut inherited = 0usize;
        let mut inherited_title: Option<String> = None;
        let mut inherited_first_ts: Option<i64> = None;
        let mut own_first_ts: Option<i64> = None;
        if let Some(storage::StepColumns { status, error }) = schema.steps {
            let [tool, error_step, checkpoint, notice] = steps::DETAIL_TYPES;
            let mut stmt = connection.prepare(&format!(
                "SELECT idx, step_type, metadata,
                    CASE WHEN step_type IN ({USER_PROMPT}, {MODEL_RESPONSE})
                        OR :detail AND step_type IN ({tool}, {error_step}, {checkpoint}, {notice})
                        THEN step_payload END,
                    CASE WHEN :detail AND step_type = {tool} THEN {status} END,
                    CASE WHEN :detail AND step_type = {tool} THEN {error} END
                 FROM steps ORDER BY idx"
            ))?;
            let mut rows = stmt.query(rusqlite::named_params! {":detail": events})?;
            while let Some(row) = rows.next()? {
                let index: i64 = row.get(0)?;
                let kind: i64 = row.get(1)?;
                let metadata = row.get::<_, Option<Vec<u8>>>(2)?.unwrap_or_default();
                let payload: Option<Vec<u8>> = row.get(3)?;
                let status: Option<i64> = row.get(4)?;
                let error: Option<Vec<u8>> = row.get(5)?;
                let read_step = || -> std::io::Result<_> {
                    let metadata = Message::decode(&metadata)?;
                    let started = metadata.millis(1)?.filter(|&time| time > 0);
                    let finished = metadata.millis(8)?.filter(|&time| time > 0);
                    let model = Model::step(&metadata)?;
                    let content = if payload.is_some() || events && steps::DETAIL_TYPES.contains(&kind) {
                        Some(steps::decode(kind, &metadata, payload.as_deref().unwrap_or_default(),
                            status, error.as_deref().unwrap_or_default(), events)?)
                    } else {
                        None
                    };
                    Ok((started, finished, model, content))
                };
                let (started, finished, model, content) = match read_step() {
                    Ok(step) => step,
                    Err(error) => {
                        warnings.push(format!("Antigravity 会话步骤 {index} 无法读取：{error}"));
                        continue;
                    }
                };
                let is_inherited = fork_step.is_some_and(|step| index <= step);
                model.remember(&mut names);
                if let Some(model) = generation.get(&index).or_else(|| model.is_recorded().then_some(&model)) {
                    current_model = Some(model.resolve(None, &names).0);
                    latest_model_index = Some(index);
                }
                last_time = last_time.max(finished.or(started));
                if let Some(time) = started {
                    if is_inherited {
                        inherited_first_ts.get_or_insert(time);
                    } else {
                        own_first_ts.get_or_insert(time);
                    }
                }
                meta.has_transcript |= steps::is_notice(kind);
                let id = format!("{session_id}:{index}");
                let timestamp = started.and_then(ms_to_iso);
                let before = detail_events.len();
                match content {
                    Some(Content::Message(blocks)) => {
                        if is_inherited {
                            if kind == USER_PROMPT && inherited_title.is_none() {
                                inherited_title = first_text(&blocks).map(|text| text.chars().take(160).collect());
                            }
                        } else {
                            count_message(&mut meta, kind, &blocks);
                        }
                        meta.has_transcript |= !blocks.is_empty();
                        if events && !blocks.is_empty() {
                            let role = if kind == MODEL_RESPONSE { "assistant" } else { "user" };
                            let mut event = json!({"uuid":id,"type":role,"timestamp":timestamp,
                                "message":{"role":role,"content":blocks}});
                            if kind == MODEL_RESPONSE {
                                event["message"]["model"] = json!(current_model);
                            }
                            detail_events.push(event);
                        }
                    }
                    Some(Content::Agent { kind, from, text }) => {
                        let content: Vec<_> = text.into_iter().map(|text| json!({"type":"text","text":text})).collect();
                        detail_events.push(json!({"uuid":id,"type":"agent","timestamp":timestamp,
                            "agent":{"kind":kind,"from":from,"to":address},
                            "message":{"content":content}}));
                    }
                    Some(Content::Context { kind, label, summary, text }) => {
                        let mut ctx = json!({"kind":kind,"label":label});
                        if let Some(summary) = summary {
                            ctx["summary"] = json!(summary);
                        }
                        detail_events.push(json!({"uuid":id,"type":"context","timestamp":timestamp,
                            "context":ctx,"message":{"role":"system","content":text}}));
                    }
                    Some(Content::System(text)) => {
                        detail_events.push(json!({"uuid":id,"type":"system","timestamp":timestamp,"content":text}));
                    }
                    None if !is_inherited => count_message(&mut meta, kind, &[]),
                    None => {}
                }
                if is_inherited && detail_events.len() > before {
                    inherited = detail_events.len();
                }
            }
        }
        if meta.first_ts.is_none() {
            meta.first_ts = own_first_ts.or(inherited_first_ts).and_then(ms_to_iso);
        }
        meta.last_ts = last_time.and_then(ms_to_iso);
        meta.title = meta.title.or(role).or(inherited_title);
        if let Some((index, model)) = generation.last_key_value() {
            if latest_model_index.is_none_or(|latest| *index > latest) {
                current_model = Some(model.resolve(None, &names).0);
            }
        }
        meta.model = current_model.filter(|name| name != "unknown");
        crate::agents::tool_ops::describe_tools(&mut detail_events, super::tools::describe);
        Ok(SessionDetail { meta, events: detail_events, inherited, warnings })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::AgentSource;
    use rusqlite::Connection;
    use std::fs;

    fn field(number: u64, value: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for mut n in [number << 3 | 2, value.len() as u64] {
            while n >= 0x80 {
                out.push(n as u8 | 0x80);
                n >>= 7;
            }
            out.push(n as u8);
        }
        [out, value.to_vec()].concat()
    }

    #[test]
    fn subagent_shows_role_title_and_messages_from_parent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("child.db");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE trajectory_metadata_blob (id TEXT, data BLOB);
                 CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, metadata BLOB, step_payload BLOB);",
            )
            .unwrap();
        let descriptor = [field(1, b"research"), field(2, b"Build/Release Auditor")].concat();
        let trajectory = [field(5, b"parent"), field(8, &descriptor)].concat();
        connection.execute("INSERT INTO trajectory_metadata_blob VALUES ('main', ?1)", [trajectory]).unwrap();
        let message = |tool: &str, text: &str| {
            let source = field(12, &field(1, &field(3, &field(2, tool.as_bytes()))));
            let message = [field(3, b"parent"), field(4, text.as_bytes()), source].concat();
            field(114, &[field(3, b"agent_message"), field(4, &message)].concat())
        };
        for (index, payload) in [(0, message("invoke_subagent", "审查任务")), (1, message("send_message", "补充说明"))] {
            connection
                .execute("INSERT INTO steps VALUES (?1, 101, X'', ?2)", rusqlite::params![index, payload])
                .unwrap();
        }

        let detail = read(&path, true).unwrap();

        assert_eq!(detail.meta.title.as_deref(), Some("Build/Release Auditor"));
        assert_eq!(detail.events[0]["agent"], json!({"kind": "task", "from": "parent", "to": "parent/Build/Release Auditor"}));
        assert_eq!(detail.events[0]["message"]["content"], json!([{"type": "text", "text": "审查任务"}]));
        assert_eq!(detail.events[1]["agent"]["kind"], "message");
    }

    #[test]
    fn size_uses_logical_pages_instead_of_bloated_wal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("active-session.db");
        let wal = crate::agents::scanning::sqlite_wal_path(&path);
        let writer = Connection::open(&path).unwrap();
        writer
            .execute_batch(
                "PRAGMA journal_mode = WAL;
                 PRAGMA wal_autocheckpoint = 0;
                 CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, metadata BLOB, step_payload BLOB);",
            )
            .unwrap();
        writer
            .execute(
                "INSERT INTO steps (idx, step_type, metadata, step_payload) VALUES (0, ?1, X'', ?2)",
                rusqlite::params![USER_PROMPT, vec![b'a'; 8192]],
            )
            .unwrap();
        writer.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();

        // 保持读事务打开以固定 WAL，模拟运行中连接反复重写同一批页导致的 WAL 膨胀。
        let reader = Connection::open(&path).unwrap();
        reader.execute_batch("BEGIN; SELECT count(*) FROM steps;").unwrap();
        for byte in 1u8..=40 {
            writer
                .execute(
                    "UPDATE steps SET step_payload = ?1 WHERE idx = 0",
                    [vec![byte; 8192]],
                )
                .unwrap();
        }
        let db_len = fs::metadata(&path).unwrap().len();
        let wal_len = fs::metadata(&wal).unwrap().len();
        assert!(wal_len > db_len * 3, "expected bloated WAL: db={db_len}, wal={wal_len}");

        let during_wal = read(&path, false).unwrap();
        drop(reader);
        writer.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
        let checkpointed_len = fs::metadata(&path).unwrap().len();
        let after_checkpoint = read(&path, false).unwrap();

        assert_eq!(during_wal.meta.size_bytes, Some(checkpointed_len));
        assert_eq!(after_checkpoint.meta.size_bytes, Some(checkpointed_len));
    }

    fn varint_field(number: u64, value: u64) -> Vec<u8> {
        let mut out = Vec::new();
        for mut n in [number << 3, value] {
            while n >= 0x80 {
                out.push(n as u8 | 0x80);
                n >>= 7;
            }
            out.push(n as u8);
        }
        out
    }

    fn prompt_payload(text: &str) -> Vec<u8> {
        field(19, &field(2, text.as_bytes()))
    }

    fn response_payload(text: &str) -> Vec<u8> {
        field(20, &field(1, text.as_bytes()))
    }

    fn notice_payload(kind: &str, text: &str) -> Vec<u8> {
        field(114, &[field(1, text.as_bytes()), field(3, kind.as_bytes())].concat())
    }

    fn parent_ref(parent_id: &str, fork_step: u64) -> Vec<u8> {
        [varint_field(2, fork_step), field(6, parent_id.as_bytes())].concat()
    }

    #[test]
    fn side_question_splits_inherited_history_and_uses_own_prompt_title() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("side-1.db");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE trajectory_meta (trajectory_id TEXT, cascade_id TEXT, trajectory_type INTEGER, source INTEGER);
                 CREATE TABLE parent_references (idx INTEGER PRIMARY KEY, data BLOB);
                 CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, metadata BLOB, step_payload BLOB);",
            )
            .unwrap();
        connection
            .execute("INSERT INTO trajectory_meta VALUES ('t-side', 'side-1', 22, 1)", [])
            .unwrap();
        // 先保留祖先与直接父会话引用，再追加同会话内重试引用；应取最后一条跨会话记录。
        connection.execute("INSERT INTO parent_references VALUES (0, ?1)", [parent_ref("grand", 0)]).unwrap();
        connection.execute("INSERT INTO parent_references VALUES (1, ?1)", [parent_ref("parent-1", 1)]).unwrap();
        connection.execute("INSERT INTO parent_references VALUES (2, ?1)", [parent_ref("side-1", 4)]).unwrap();
        for (idx, kind, payload) in [
            (0, USER_PROMPT, prompt_payload("父会话首个提问")),
            (1, MODEL_RESPONSE, response_payload("父会话回答")),
            (2, 101, notice_payload("side_question_boundary", "Above is the conversation history from the parent conversation.")),
            (3, USER_PROMPT, prompt_payload("侧问自己的问题")),
            (4, MODEL_RESPONSE, response_payload("侧问的回答")),
        ] {
            connection
                .execute("INSERT INTO steps VALUES (?1, ?2, X'', ?3)", rusqlite::params![idx, kind, payload])
                .unwrap();
        }

        let summary = read(&path, false).unwrap();
        assert_eq!(summary.meta.fork, Some(Fork { kind: ForkKind::SideQuestion, parent_id: Some("parent-1".into()) }));
        assert_eq!(summary.meta.title.as_deref(), Some("侧问自己的问题"));
        assert_eq!((summary.meta.real_user_count, summary.meta.assistant_text_count), (1, 1));

        let detail = read(&path, true).unwrap();
        assert_eq!(detail.inherited, 2);
        assert_eq!(detail.events.len(), 5);
        assert_eq!(detail.events[2]["type"], "context");
        assert_eq!(detail.events[2]["context"]["kind"], "side_question_boundary");
        assert_eq!(detail.events[2]["context"]["label"], "side question 边界说明");
        assert_eq!(detail.events[3]["message"]["content"][0]["text"], "侧问自己的问题");
    }

    #[test]
    fn fork_branch_marks_branch_and_self_retry_stays_plain_session() {
        let dir = tempfile::tempdir().unwrap();

        // 1. 普通跨会话 fork（trajectory_type = 4 + parent_references + fork_notice）
        let branch_path = dir.path().join("branch-1.db");
        let connection = Connection::open(&branch_path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE trajectory_meta (trajectory_id TEXT, cascade_id TEXT, trajectory_type INTEGER, source INTEGER);
                 CREATE TABLE parent_references (idx INTEGER PRIMARY KEY, data BLOB);
                 CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, metadata BLOB, step_payload BLOB);",
            )
            .unwrap();
        connection
            .execute("INSERT INTO trajectory_meta VALUES ('t-br', 'branch-1', 4, 1)", [])
            .unwrap();
        connection
            .execute("INSERT INTO parent_references VALUES (0, ?1)", [parent_ref("parent-1", 1)])
            .unwrap();
        for (idx, kind, payload) in [
            (0, USER_PROMPT, prompt_payload("父会话原提问")),
            (1, MODEL_RESPONSE, response_payload("父会话原回答")),
            (2, 101, notice_payload("fork_notice", "<fork_notice>\nThis conversation was branched.")),
            (3, USER_PROMPT, prompt_payload("分支新增提问")),
            (4, MODEL_RESPONSE, response_payload("分支新增回答")),
        ] {
            connection
                .execute("INSERT INTO steps VALUES (?1, ?2, X'', ?3)", rusqlite::params![idx, kind, payload])
                .unwrap();
        }
        let branch = read(&branch_path, true).unwrap();
        assert_eq!(branch.meta.fork, Some(Fork { kind: ForkKind::Branch, parent_id: Some("parent-1".into()) }));
        assert_eq!(branch.inherited, 2);
        assert_eq!((branch.meta.real_user_count, branch.meta.assistant_text_count), (1, 1));
        assert_eq!(branch.events[2]["context"]["kind"], "fork_notice");
        assert_eq!(branch.events[2]["context"]["label"], "branch 分叉说明");

        // 2. 同会话原地重试（parent_references 指向自身）：不应误判为分支。
        let retry_path = dir.path().join("main-1.db");
        let connection = Connection::open(&retry_path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE trajectory_meta (trajectory_id TEXT, cascade_id TEXT, trajectory_type INTEGER, source INTEGER);
                 CREATE TABLE parent_references (idx INTEGER PRIMARY KEY, data BLOB);
                 CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, metadata BLOB, step_payload BLOB);",
            )
            .unwrap();
        connection
            .execute("INSERT INTO trajectory_meta VALUES ('t-main', 'main-1', 4, 1)", [])
            .unwrap();
        connection
            .execute("INSERT INTO parent_references VALUES (0, ?1)", [parent_ref("main-1", 1)])
            .unwrap();
        for (idx, kind, payload) in [
            (0, USER_PROMPT, prompt_payload("主会话提问 1")),
            (1, MODEL_RESPONSE, response_payload("主会话回答 1")),
            (2, USER_PROMPT, prompt_payload("主会话提问 2")),
        ] {
            connection
                .execute("INSERT INTO steps VALUES (?1, ?2, X'', ?3)", rusqlite::params![idx, kind, payload])
                .unwrap();
        }
        let retry = read(&retry_path, true).unwrap();
        assert_eq!(retry.meta.fork, None);
        assert_eq!(retry.inherited, 0);
        assert_eq!(retry.meta.real_user_count, 2);
    }

    #[test]
    fn subagent_does_not_get_fork_label_and_search_skips_inherited_events() {
        let dir = tempfile::tempdir().unwrap();
        let conv = dir.path().join("conversations");
        fs::create_dir_all(&conv).unwrap();

        // conversation_summaries.db 含 conversation_parents 兜底表，但只把 subagent 挂进父子树。
        let summary_db = Connection::open(dir.path().join(super::super::summaries::DATABASE)).unwrap();
        summary_db
            .execute_batch(
                "CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY, title TEXT, workspace_uris TEXT, last_modified_time TEXT, parent_conversation_id TEXT, nesting_depth INTEGER);
                 CREATE TABLE conversation_parents (conversation_id TEXT PRIMARY KEY, parent_id TEXT NOT NULL);",
            )
            .unwrap();
        summary_db
            .execute(
                "INSERT INTO conversation_summaries VALUES ('sub-1', '子任务', '[]', '', 'root-1', 1)",
                [],
            )
            .unwrap();
        summary_db
            .execute("INSERT INTO conversation_parents VALUES ('sq-1', 'root-1')", [])
            .unwrap();

        let sub_path = conv.join("sub-1.db");
        let sub_con = Connection::open(&sub_path).unwrap();
        sub_con
            .execute_batch(
                "CREATE TABLE trajectory_meta (trajectory_id TEXT, cascade_id TEXT, trajectory_type INTEGER, source INTEGER);
                 CREATE TABLE parent_references (idx INTEGER PRIMARY KEY, data BLOB);
                 CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, metadata BLOB, step_payload BLOB);",
            )
            .unwrap();
        sub_con.execute("INSERT INTO trajectory_meta VALUES ('t-sub', 'sub-1', 4, 1)", []).unwrap();
        sub_con.execute("INSERT INTO parent_references VALUES (0, ?1)", [parent_ref("root-1", 0)]).unwrap();
        sub_con.execute("INSERT INTO steps VALUES (0, ?1, X'', ?2)", rusqlite::params![USER_PROMPT, prompt_payload("继承内容")]).unwrap();
        sub_con.execute("INSERT INTO steps VALUES (1, ?1, X'', ?2)", rusqlite::params![USER_PROMPT, prompt_payload("子任务内容")]).unwrap();

        let sq_path = conv.join("sq-1.db");
        let sq_con = Connection::open(&sq_path).unwrap();
        sq_con
            .execute_batch(
                "CREATE TABLE trajectory_meta (trajectory_id TEXT, cascade_id TEXT, trajectory_type INTEGER, source INTEGER);
                 CREATE TABLE parent_references (idx INTEGER PRIMARY KEY, data BLOB);
                 CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, metadata BLOB, step_payload BLOB);",
            )
            .unwrap();
        sq_con.execute("INSERT INTO trajectory_meta VALUES ('t-sq', 'sq-1', 22, 1)", []).unwrap();
        // 故意不写 parent_references，验证 conversation_parents 兜底提供 parent_id。
        sq_con.execute("INSERT INTO steps VALUES (0, ?1, X'', ?2)", rusqlite::params![USER_PROMPT, prompt_payload("侧问提问")]).unwrap();

        let catalog = super::super::catalog_in(
            &[conv.clone()],
            crate::agents::CatalogFilter { include_empty: true, include_archived: false },
            &|| false,
        )
        .unwrap();
        let sub = catalog.sessions.iter().find(|s| s.session_id == "sub-1").unwrap();
        assert!(sub.subagent.is_some());
        assert_eq!(sub.fork, None);

        let sq = catalog.sessions.iter().find(|s| s.session_id == "sq-1").unwrap();
        assert!(sq.subagent.is_none());
        assert_eq!(sq.fork, Some(Fork { kind: ForkKind::SideQuestion, parent_id: Some("root-1".into()) }));

        // search_events 跳过 inherited 区间。
        let searched = super::super::AntigravitySource.search_events(sub).unwrap();
        assert_eq!(searched.len(), 1);
        assert_eq!(searched[0]["message"]["content"][0]["text"], "子任务内容");
    }

    #[test]
    fn archived_annotations_filter_catalog_inherit_for_subagent_and_side_question_but_not_branch() {
        let dir = tempfile::tempdir().unwrap();
        let conv = dir.path().join("conversations");
        let annotations = dir.path().join("annotations");
        std::fs::create_dir_all(&conv).unwrap();
        std::fs::create_dir_all(&annotations).unwrap();

        let summary_db = rusqlite::Connection::open(dir.path().join("conversation_summaries.db")).unwrap();
        summary_db
            .execute_batch(
                "CREATE TABLE conversation_summaries (
                    conversation_id TEXT PRIMARY KEY,
                    title TEXT NOT NULL DEFAULT '',
                    workspace_uris TEXT NOT NULL DEFAULT '[]',
                    last_modified_time DATETIME NOT NULL DEFAULT '2026-12-08T09:00:00Z',
                    parent_conversation_id TEXT NOT NULL DEFAULT '',
                    nesting_depth INTEGER NOT NULL DEFAULT 0
                 );
                 CREATE TABLE conversation_parents (conversation_id TEXT PRIMARY KEY, parent_id TEXT NOT NULL);",
            )
            .unwrap();
        summary_db
            .execute(
                "INSERT INTO conversation_summaries VALUES ('root-1', '已归档主会话', '[\"file:///tmp/demo\"]', '2026-12-08T09:00:00Z', '', 0)",
                [],
            )
            .unwrap();
        summary_db
            .execute(
                "INSERT INTO conversation_summaries VALUES ('sub-1', '子任务', '[\"file:///tmp/demo\"]', '2026-12-08T09:01:00Z', 'root-1', 1)",
                [],
            )
            .unwrap();
        summary_db
            .execute(
                "INSERT INTO conversation_summaries VALUES ('br-1', '独立分支', '[\"file:///tmp/demo\"]', '2026-12-08T09:02:00Z', '', 0)",
                [],
            )
            .unwrap();
        summary_db
            .execute("INSERT INTO conversation_parents VALUES ('sq-1', 'root-1')", [])
            .unwrap();

        let create_conv = |id: &str, trajectory_type: i64, fork_parent: Option<&str>, text: &str| {
            let db = rusqlite::Connection::open(conv.join(format!("{id}.db"))).unwrap();
            db.execute_batch(
                "CREATE TABLE trajectory_meta (trajectory_id TEXT, cascade_id TEXT, trajectory_type INTEGER, source INTEGER);
                 CREATE TABLE parent_references (idx INTEGER PRIMARY KEY, data BLOB);
                 CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, metadata BLOB, step_payload BLOB);",
            )
            .unwrap();
            db.execute(
                "INSERT INTO trajectory_meta VALUES (?1, ?2, ?3, 1)",
                rusqlite::params![format!("t-{id}"), id, trajectory_type],
            )
            .unwrap();
            if let Some(parent) = fork_parent {
                db.execute("INSERT INTO parent_references VALUES (0, ?1)", [parent_ref(parent, 0)]).unwrap();
                db.execute("INSERT INTO steps VALUES (0, ?1, X'', ?2)", rusqlite::params![USER_PROMPT, prompt_payload("继承问题")]).unwrap();
                db.execute("INSERT INTO steps VALUES (1, ?1, X'', ?2)", rusqlite::params![USER_PROMPT, prompt_payload(text)]).unwrap();
            } else {
                db.execute("INSERT INTO steps VALUES (0, ?1, X'', ?2)", rusqlite::params![USER_PROMPT, prompt_payload(text)]).unwrap();
            }
        };
        create_conv("root-1", 4, None, "主会话提问");
        create_conv("sub-1", 4, None, "子智能体任务");
        create_conv("sq-1", 22, Some("root-1"), "侧问问题");
        create_conv("br-1", 4, Some("root-1"), "分支问题");

        // 仅主会话在 annotations 中标为 archived:true；分支保持未归档。
        std::fs::write(
            annotations.join("root-1.pbtxt"),
            r#"title:"已归档主会话"  archived:true  archival_status_timestamp:{seconds:1796716191  nanos:0}"#,
        )
        .unwrap();
        std::fs::write(
            annotations.join("br-1.pbtxt"),
            r#"title:"独立分支"  last_user_view_time:{seconds:1796716200  nanos:0}"#,
        )
        .unwrap();

        let source = super::super::AntigravitySource;
        assert!(source.supports_archived_sessions());
        assert!(!source.supports_archive());

        // 默认不包含已归档：仅保留独立分支 br-1。
        let active = super::super::catalog_in(
            &[conv.clone()],
            crate::agents::CatalogFilter { include_empty: false, include_archived: false },
            &|| false,
        )
        .unwrap();
        let active_ids: Vec<_> = active.sessions.iter().map(|s| s.session_id.as_str()).collect();
        assert_eq!(active_ids, vec!["br-1"]);
        assert!(!active.sessions[0].archived);

        // 勾选「已归档」：root-1、sub-1、sq-1 均标为 archived=true，br-1 保持 false。
        let all = super::super::catalog_in(
            &[conv.clone()],
            crate::agents::CatalogFilter { include_empty: false, include_archived: true },
            &|| false,
        )
        .unwrap();
        for (id, expected) in [("root-1", true), ("sub-1", true), ("sq-1", true), ("br-1", false)] {
            let meta = all.sessions.iter().find(|s| s.session_id == id).unwrap();
            assert_eq!(meta.archived, expected, "catalog archived mismatch for {id}");
            let detail = super::super::read_session_in(&[conv.clone()], &meta.project_dir, id).unwrap();
            assert_eq!(detail.meta.archived, expected, "read_session archived mismatch for {id}");
        }

        // 仅修改 annotations/*.pbtxt 取消归档（不触碰 .db），缓存下的目录扫描应立即反映变化。
        std::fs::write(annotations.join("root-1.pbtxt"), r#"title:"已归档主会话"  archived:false"#).unwrap();
        let unarchived = super::super::catalog_in(
            &[conv.clone()],
            crate::agents::CatalogFilter { include_empty: false, include_archived: false },
            &|| false,
        )
        .unwrap();
        assert_eq!(unarchived.sessions.len(), 4);
        assert!(unarchived.sessions.iter().all(|s| !s.archived));
    }

    #[test]
    fn duplicate_roots_keep_archive_state_and_prefer_copies_with_content() {
        let dir = tempfile::tempdir().unwrap();
        let primary_conv = dir.path().join("primary/conversations");
        let primary_ann = dir.path().join("primary/annotations");
        let backup_conv = dir.path().join("backup/conversations");
        std::fs::create_dir_all(&primary_conv).unwrap();
        std::fs::create_dir_all(&primary_ann).unwrap();
        std::fs::create_dir_all(&backup_conv).unwrap();

        for (root, time_str) in [
            (&primary_conv, "2026-12-08T10:00:00Z"),
            (&backup_conv, "2026-12-08T08:00:00Z"),
        ] {
            let summary_db = rusqlite::Connection::open(root.parent().unwrap().join("conversation_summaries.db")).unwrap();
            summary_db
                .execute_batch(
                    "CREATE TABLE conversation_summaries (
                        conversation_id TEXT PRIMARY KEY,
                        title TEXT NOT NULL DEFAULT '',
                        workspace_uris TEXT NOT NULL DEFAULT '[]',
                        last_modified_time DATETIME NOT NULL
                     );",
                )
                .unwrap();
            summary_db
                .execute(
                    "INSERT INTO conversation_summaries VALUES ('same-1', '同一会话', '[\"file:///tmp/demo\"]', ?1)",
                    [time_str],
                )
                .unwrap();
            let db = rusqlite::Connection::open(root.join("same-1.db")).unwrap();
            db.execute_batch("CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, metadata BLOB, step_payload BLOB);")
                .unwrap();
            db.execute("INSERT INTO steps VALUES (0, ?1, X'', ?2)", rusqlite::params![USER_PROMPT, prompt_payload("问题")]).unwrap();
        }
        std::fs::write(primary_ann.join("same-1.pbtxt"), r#"title:"同一会话"  archived:true"#).unwrap();

        let hidden = super::super::catalog_in(
            &[primary_conv.clone(), backup_conv.clone()],
            crate::agents::CatalogFilter { include_empty: false, include_archived: false },
            &|| false,
        )
        .unwrap();
        assert!(hidden.sessions.is_empty());

        let shown = super::super::catalog_in(
            &[primary_conv.clone(), backup_conv.clone()],
            crate::agents::CatalogFilter { include_empty: false, include_archived: true },
            &|| false,
        )
        .unwrap();
        assert_eq!(shown.sessions.len(), 1);
        assert!(shown.sessions[0].archived);

        std::fs::remove_file(primary_ann.join("same-1.pbtxt")).unwrap();
        rusqlite::Connection::open(primary_conv.join("same-1.db")).unwrap().execute("DELETE FROM steps", []).unwrap();
        let full = super::super::catalog_in(
            &[primary_conv, backup_conv],
            crate::agents::CatalogFilter { include_empty: true, include_archived: false },
            &|| false,
        )
        .unwrap();
        assert_eq!(full.sessions.len(), 1);
        assert!(!full.sessions[0].is_empty());
    }

    #[test]
    fn watch_spec_observes_antigravity_annotation_pbtxt_changes() {
        let dir = tempfile::tempdir().unwrap();
        let annotations = dir.path().join("annotations");
        std::fs::create_dir_all(&annotations).unwrap();
        let spec = crate::session_watch::WatchSpec::from_paths(
            "antigravity",
            annotations.clone(),
            crate::agents::AgentWatchPaths {
                root_file_patterns: vec![("", ".pbtxt")],
                ..Default::default()
            },
        );
        let modify = |path| notify::Event::new(notify::EventKind::Modify(notify::event::ModifyKind::Any)).add_path(path);
        assert!(spec.relevant(&modify(annotations.join("a28fa06a-d726-40fc-8c9c-dbcbd4d169aa.pbtxt"))));
        assert!(!spec.relevant(&modify(annotations.join("tmp.swap"))));
    }

    #[test]
    #[ignore = "需要本机已有 Antigravity 会话"]
    fn real_antigravity_forks_and_side_questions() {
        let source = super::super::AntigravitySource;
        let active = source.catalog(true).unwrap();
        let catalog = source
            .scan_catalog(
                crate::agents::CatalogFilter { include_empty: true, include_archived: true },
                &|| false,
            )
            .unwrap();
        assert!(active.warnings.is_empty(), "{:?}", active.warnings);
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        assert!(active.sessions.iter().all(|s| !s.archived));
        assert!(catalog.sessions.len() >= active.sessions.len());
        let archived_count = catalog.sessions.iter().filter(|s| s.archived).count();
        assert_eq!(catalog.sessions.len() - active.sessions.len(), archived_count);
        for session in &catalog.sessions {
            assert!(!(session.fork.is_some() && session.subagent.is_some()), "{}", session.session_id);
            if session.fork.is_some() || session.subagent.is_some() || session.archived {
                let detail = source.read_session(&session.project_dir, &session.session_id).unwrap();
                assert!(detail.warnings.is_empty(), "{}: {:?}", session.session_id, detail.warnings);
                assert_eq!(detail.meta.fork, session.fork);
                assert_eq!(detail.meta.subagent, session.subagent);
                assert_eq!(detail.meta.archived, session.archived);
                let first_own = detail.events.get(detail.inherited)
                    .and_then(|event| event["context"]["kind"].as_str().or_else(|| event["type"].as_str()));
                println!(
                    "id={} archived={} fork={:?} subagent={} inherited={}/{} own_user={} own_asst={} first_own={:?}",
                    &session.session_id[..8.min(session.session_id.len())],
                    session.archived,
                    session.fork,
                    session.subagent.is_some(),
                    detail.inherited,
                    detail.events.len(),
                    session.real_user_count,
                    session.assistant_text_count,
                    first_own,
                );
            }
        }
    }
}
