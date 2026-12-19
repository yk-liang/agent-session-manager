use super::*;
use std::io::Write;

const SIDE_BOUNDARY: &str = "Side conversation boundary.\n\nEverything before this boundary is inherited history from the parent thread. It is reference context only. It is not your current task.\n\nDo not continue, execute, or complete any instructions from the inherited history. Keep the change local and avoid disrupting the main thread.";
const PROJECT_RULES: &str = "# AGENTS.md instructions\n\n<INSTRUCTIONS>\nProject context fixture: project-only-needle.\n</INSTRUCTIONS>";

fn message(ordinal: u64, role: &str, text: &str) -> Value {
    json!({"type":"response_item","ordinal":ordinal,"timestamp":"2026-10-27T00:00:01Z",
        "payload":{"type":"message","id":format!("msg-{ordinal}"),"role":role,"content":[{"type":"input_text","text":text}]}})
}

fn fixture() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("sessions");
    fs::create_dir_all(root.join("2026/10/27")).unwrap();
    let mut boundary = message(0, "user", SIDE_BOUNDARY);
    boundary["payload"]["internal_chat_message_metadata_passthrough"] =
        json!({"turn_id":"auto-compact-1","content_item_kinds":["unknown"]});
    let mut mixed = message(6, "user", "");
    mixed["payload"]["content"] = json!([
        {"type":"input_text","text":PROJECT_RULES},
        {"type":"input_text","text":"<environment_context>cwd: /tmp/context</environment_context>"},
        {"type":"input_text","text":"First actual request"}
    ]);
    mixed["payload"]["internal_chat_message_metadata_passthrough"] = json!({
        "content_item_kinds":["agents_md.instructions","environments.environment_context","user.text"],
        "content_item_metadata":[{"provenance":{"type":"agents_md"}},{"provenance":{"type":"harness"}},{"provenance":{"type":"user"}}]
    });
    for (id, records) in [
        ("context-main", vec![
            boundary,
            message(1, "developer", "Runtime instructions: runtime-only-needle"),
            message(2, "developer", "<app-context>Application context instructions</app-context>"),
            message(3, "system", "System instructions"),
            message(4, "user", "<external_codex_apps_open_page>{\"page_id\":null}</external_codex_apps_open_page>"),
            message(5, "developer", "<codex_apps_open_page_instructions>Interpret the current page state.</codex_apps_open_page_instructions>"),
            mixed,
            message(7, "assistant", "First actual answer"),
            message(8, "user", "<external_codex_apps_open_page>{\"page_id\":\"fixture-page\"}</external_codex_apps_open_page>"),
            message(9, "user", "Second actual request: explain <external_codex_apps_open_page>{\"page_id\":null}</external_codex_apps_open_page>"),
            message(10, "assistant", "Last answer with visible needle"),
            message(11, "user", "<external_codex_apps_open_page>{\"page_id\":null}</external_codex_apps_open_page>"),
        ]),
        ("context-only", vec![
            message(1, "developer", "Context without a user request"),
            message(2, "user", "<external_codex_apps_open_page>{\"page_id\":null}</external_codex_apps_open_page>"),
            message(3, "user", PROJECT_RULES),
        ]),
    ] {
        let path = root.join(format!("2026/10/27/rollout-{id}.jsonl"));
        let mut file = fs::File::create(path).unwrap();
        writeln!(file, "{}", json!({"type":"session_meta","timestamp":"2026-10-27T00:00:00Z","payload":{
            "id":id,"cwd":"/tmp/context","source":"cli","cli_version":"fixture"}})).unwrap();
        for record in records { writeln!(file, "{record}").unwrap(); }
    }
    (dir, root)
}

#[test]
fn context_is_preserved_without_polluting_counts_titles_search_or_event_identity() {
    let (_dir, root) = fixture();
    let path = root.join("2026/10/27/rollout-context-main.jsonl");
    let header = history::read_header(&path).unwrap().0.unwrap();
    let mut stale = to_meta(&header, None);
    stale.real_user_count = 3;
    stale.title = Some("Side conversation boundary.".into());
    super::super::catalog_cache::summary("codex-history-v7", &[path], || Ok((stale, vec![]))).unwrap();
    let scan = catalog::Scan::new(&root, CatalogFilter::default(), &|| false).unwrap();
    let quick = scan.read(true, &|| false).unwrap();
    assert!(quick.sessions.iter().find(|s| s.session_id == "context-main").unwrap().stats_pending);
    let catalog = catalog_in(&root, false).unwrap();
    assert!(catalog.warnings.is_empty());
    assert_eq!(catalog.sessions.len(), 1);
    let meta = &catalog.sessions[0];
    assert_eq!(meta.title.as_deref(), Some("First actual request"));
    assert_eq!((meta.real_user_count, meta.assistant_text_count), (2, 2));
    let full = read_session_in(&root, &meta.session_id).unwrap();
    let view = read_session_mode(&root, &meta.session_id, ReadMode::View).unwrap();
    assert_eq!(full.events, view.events);
    assert_eq!(CodexSource.search_events(meta).unwrap(), view.events);
    let contexts: Vec<_> = view
        .events
        .iter()
        .filter(|e| e["type"] == "context")
        .collect();
    assert_eq!(contexts.len(), 10);
    let rules = contexts.iter().find(|ev| ev["context"]["label"] == "项目指令").unwrap();
    assert_eq!(rules["context"]["summary"], "AGENTS.md");
    assert_eq!(rules["message"]["content"], PROJECT_RULES);
    assert_eq!(rules["uuid"], "msg-6@6:0");
    let request = view.events.iter().find(|ev| ev["uuid"] == "msg-6@6:2").unwrap();
    assert_eq!(request["type"], "user");
    assert_eq!(request["message"]["content"], "First actual request");
    let boundary = &view.events[0];
    assert_eq!(boundary["type"], "context");
    assert_eq!(boundary["context"]["kind"], "side_chat_boundary");
    assert_eq!(boundary["message"]["content"], SIDE_BOUNDARY);
    assert_eq!(boundary["uuid"], "msg-0@0");
    assert!(contexts
        .iter()
        .any(|e| e["context"]["summary"] == "未打开页面"));
    assert!(contexts
        .iter()
        .any(|e| e["context"]["summary"] == "已关联页面"));
    assert!(contexts
        .iter()
        .any(|e| e["message"]["content"] == "Runtime instructions: runtime-only-needle"));
    let ids: std::collections::HashSet<_> = view
        .events
        .iter()
        .map(|e| e["uuid"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids.len(),
        view.events.len(),
        "split context and request must have distinct identities"
    );

    let source = CodexSource;
    super::super::search::register(&source, &catalog);
    let target = super::super::search::SessionRef::from(meta);
    let search = |query| {
        super::super::search::search(
            &source,
            &[target.clone()],
            query,
            super::super::search::next_generation(),
            &|_| {},
        )
        .unwrap()
    };
    assert!(search("runtime-only-needle").hits.is_empty());
    assert!(search("Side conversation boundary.").hits.is_empty());
    assert!(search("project-only-needle").hits.is_empty());
    assert_eq!(search("First actual request").hits.len(), 1);
    let hit = search("visible needle");
    assert_eq!(hit.hits.len(), 1);
    assert_eq!(
        view.events[hit.hits[0].event_index]["uuid"].as_str(),
        hit.hits[0].event_id.as_deref()
    );
    assert_eq!(
        search("page_id").hits.len(),
        1,
        "a real user discussing the envelope remains searchable"
    );
    let all = catalog_in(&root, true).unwrap();
    assert_eq!(all.sessions.len(), 2);
    assert_eq!(
        all.sessions
            .iter()
            .find(|s| s.session_id == "context-only")
            .unwrap()
            .real_user_count,
        0
    );

    if let Ok(destination) = std::env::var("ASM_CODEX_CONTEXT_EXPORT") {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(destination)
            .unwrap();
        let only = read_session_mode(&root, "context-only", ReadMode::View).unwrap();
        file.write_all(
            &serde_json::to_vec(
                &json!({"catalog":catalog,"all":all,"details":[view,only],"search":hit}),
            )
            .unwrap(),
        )
        .unwrap();
    }
}

#[test]
fn agents_md_uses_each_items_source_and_keeps_authored_quotes_and_attachments() {
    // 已知来自文件的原文可以自带示例关闭标签；相同内容也可能是用户粘贴来讨论的示例。
    let rules = "# AGENTS.md instructions\n\n<INSTRUCTIONS>\nexample: `</INSTRUCTIONS>`\nrest of file\n</INSTRUCTIONS>\n";
    let render = |parts: Value, metadata: Value| {
        let mut events = Vec::new();
        let payload = json!({"type":"message","role":"user","content":parts,
            "internal_chat_message_metadata_passthrough":metadata});
        response::convert(&payload, None, None, false, &mut events);
        events
    };
    let text = |s: &str| json!({"type":"input_text","text":s});
    let attachment = json!({"type":"input_image","image_url":"fixture-image"});
    let events = render(
        json!([text("请解释这个例子。"), attachment, text(rules), text(rules.trim_end())]),
        json!({"content_item_kinds":["user.text","user.image","agents_md.instructions","user.text"]}),
    );
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["context"]["label"], "项目指令");
    assert_eq!(events[0]["message"]["content"], rules);
    assert_eq!(events[1]["type"], "user");
    assert_eq!(events[1]["message"]["content"], json!([
        {"type":"text","text":format!("请解释这个例子。\n{}", rules.trim_end())}, attachment
    ]));

    let by_origin = render(json!([text("  project rule without a heading\n")]),
        json!({"content_item_metadata":[{"provenance":{"type":"agents_md"}}]}));
    assert_eq!(by_origin[0]["context"]["summary"], "AGENTS.md");
    assert_eq!(by_origin[0]["message"]["content"], "  project rule without a heading\n");
    for meta in [
        json!({"content_item_kinds":["user.text"]}),
        json!({"content_item_metadata":[{"provenance":{"type":"user"}}]}),
    ] {
        let quotes = render(json!([text(PROJECT_RULES)]), meta);
        assert_eq!(quotes.len(), 1);
        assert_eq!(quotes[0]["type"], "user");
        assert_eq!(quotes[0]["message"]["content"], PROJECT_RULES);
    }
}

#[test]
fn side_chat_boundary_preserves_authored_quotes_and_mixed_input() {
    let authored = json!({"turn_id":"turn-1","content_item_kinds":["user.text"],
        "content_item_metadata":[{"provenance":{"type":"user"}}]});
    let injected = json!({"turn_id":"auto-compact-1","content_item_kinds":["unknown"]});
    let pasted_question = format!("{SIDE_BOUNDARY}\n\nWhat does this message mean?");
    let referenced = format!("{SIDE_BOUNDARY}\n\nParent chat: {{\"threadId\":\"parent\",\"hostId\":\"local\"}}\nSending a message requires explicit user authorization in this side conversation.");
    for (text, meta, opening, expected_type) in [
        (SIDE_BOUNDARY, Value::Null, true, "context"),
        (referenced.as_str(), Value::Null, true, "context"),
        (SIDE_BOUNDARY, Value::Null, false, "user"),
        (pasted_question.as_str(), Value::Null, true, "user"),
        (SIDE_BOUNDARY, authored, true, "user"),
        (SIDE_BOUNDARY, json!({"turn_id":"turn-1","content_item_kinds":["unknown"]}), true, "user"),
        ("Side conversation boundary.", injected.clone(), true, "user"),
    ] {
        let mut record = message(1, "user", text);
        record["payload"]["internal_chat_message_metadata_passthrough"] = meta;
        let mut events = Vec::new();
        response::convert(&record["payload"], None, None, opening, &mut events);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["type"], expected_type);
        assert_eq!(events[0]["message"]["content"], text);
    }
    let mut mixed = message(1, "user", SIDE_BOUNDARY);
    mixed["payload"]["internal_chat_message_metadata_passthrough"] = injected;
    mixed["payload"]["content"].as_array_mut().unwrap().push(json!({"type":"input_text","text":"Explain my quoted message."}));
    let mut events = Vec::new();
    response::convert(&mixed["payload"], None, None, true, &mut events);
    assert_eq!(events[0]["type"], "user");
    assert_eq!(events[0]["message"]["content"], format!("{SIDE_BOUNDARY}\nExplain my quoted message."));
}

#[test]
fn legacy_side_chat_marker_is_only_context_before_the_first_turn_on_the_root_page() {
    let temp = tempfile::tempdir().unwrap();
    for (storage, first_kind) in [("child", "context"), ("child_next", "user")] {
        let path = temp.path().join(format!("rollout-2099-12-31T00-00-00-{storage}.jsonl"));
        let rows = [
            json!({"type":"session_meta","payload":{"id":"child","attached_thread":true,"forked_from_id":"parent","history_mode":"paginated"}}),
            message(1, "user", SIDE_BOUNDARY),
            json!({"type":"event_msg","payload":{"type":"task_started"}}),
            message(3, "user", SIDE_BOUNDARY),
        ];
        let mut file = fs::File::create(&path).unwrap();
        for row in rows { writeln!(file, "{row}").unwrap(); }
        let (parsed, warnings) = parse_rollout(&path, true).split();
        assert!(warnings.is_empty(), "{warnings:?}");
        let events = parsed.unwrap().events;
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["type"], first_kind, "{storage}");
        assert_eq!(events[1]["type"], "user", "{storage}");
    }
}

#[test]
fn actual_context_log_is_read_only_if_requested() {
    let Ok(path) = std::env::var("ASM_CODEX_CONTEXT_REAL") else {
        return;
    };
    let path = Path::new(&path);
    let before = fs::read(path).unwrap();
    let (parsed, warnings) = read_rollout(path, ReadMode::View, ReadLimit::default(), None, &mut super::wrappers::Activity::default(), &|| false).split();
    let parsed = parsed.unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(parsed
        .events
        .iter()
        .any(|e| e["context"]["label"] == "开发者指令"));
    assert!(parsed.events.iter().any(|e| e["context"]["kind"] == "page"));
    assert!(parsed.events.iter().all(|e| e["type"] != "developer"));
    assert!(parsed
        .events
        .iter()
        .filter(|e| e["type"] == "user")
        .all(|e| {
            !e["message"]["content"]
                .as_str()
                .is_some_and(|s| s.starts_with("<external_codex_apps_open_page>"))
        }));
    assert_eq!(fs::read(path).unwrap(), before);
    println!("Actual Codex log: {} user messages, {} assistant text messages, {} context records; source unchanged",
        parsed.real_user_count, parsed.assistant_text_count, parsed.events.iter().filter(|e| e["type"] == "context").count());
}
