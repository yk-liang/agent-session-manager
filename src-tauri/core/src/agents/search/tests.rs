use super::*;
use crate::agents::claude_family::{self, FamilyOptions};
use crate::agents::SessionDetail;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::fs;
use std::sync::atomic::AtomicUsize;

const OPTIONS: FamilyOptions = FamilyOptions::QODER;

struct Fixture {
    dir: tempfile::TempDir,
    reads: AtomicUsize,
    on_read: Option<Box<dyn Fn() -> Result<(), String> + Send + Sync>>,
}

impl Fixture {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            reads: AtomicUsize::new(0),
            on_read: None,
        }
    }
    fn file(&self, project: &str, id: &str) -> PathBuf {
        self.dir
            .path()
            .join("projects")
            .join(project)
            .join(format!("{id}.jsonl"))
    }
    fn write(&self, project: &str, id: &str, events: &[Value]) {
        let path = self.file(project, id);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            events
                .iter()
                .map(|event| format!("{event}\n"))
                .collect::<String>(),
        )
        .unwrap();
    }
    fn register(&self, engine: &SearchEngine) -> Vec<SessionRef> {
        let catalog = self.catalog(true).unwrap();
        let targets = catalog.sessions.iter().map(SessionRef::from).collect();
        engine.register(self, &catalog);
        targets
    }
    fn reads(&self) -> usize {
        self.reads.load(Ordering::Relaxed)
    }
}

impl AgentSource for Fixture {
    fn id(&self) -> &'static str {
        "fixture"
    }
    fn display_name(&self) -> &'static str {
        "Fixture"
    }
    fn is_installed(&self) -> bool {
        true
    }
    fn data_dir(&self) -> Option<PathBuf> {
        Some(self.dir.path().to_path_buf())
    }
    fn scan_catalog(&self, filter: crate::agents::CatalogFilter, cancelled: &dyn Fn() -> bool) -> Result<Catalog, String> {
        claude_family::catalog(&self.dir.path().join("projects"), OPTIONS, filter.include_empty, cancelled)
    }
    fn read_session(&self, project: &str, id: &str) -> Result<SessionDetail, String> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        if let Some(callback) = &self.on_read {
            callback()?;
        }
        claude_family::read_session(&self.dir.path().join("projects"), project, id, OPTIONS)
    }
    fn resume_command(&self, _: &str, _: bool) -> Option<String> {
        None
    }
}

fn message(text: &str) -> Value {
    json!({"type":"assistant","uuid":"answer","message":{"content":text}})
}

fn search(engine: &SearchEngine, fixture: &Fixture, targets: &[SessionRef], query: &str, generation: u64) -> SearchResult {
    engine.search(fixture, targets, query, generation, &|_| {}).unwrap()
}

#[test]
fn matches_visible_body_and_keeps_detail_event_position() {
    let fixture = Fixture::new();
    fixture.write("one", "aaaa", &[
        json!({"type":"user","isMeta":true,"message":{"content":"needle meta"}}),
        json!({"type":"system","content":"needle system"}),
        json!({"type":"assistant","message":{"content":[{"type":"thinking","thinking":"needle"},{"type":"tool_use","input":{"needle":true}}]}}),
        json!({"type":"user","message":{"content":[{"type":"tool_result","content":"needle tool result"}]}}),
        json!({"type":"assistant","uuid":"hit-id","message":{"content":[null,{"type":"text","text":{"malformed":true}},{"type":"text","text":"正常正文"},{"type":"text","text":"中文 😀 NeEdLe 的正文"}]}}),
    ]);
    let engine = SearchEngine::new(1024);
    let targets = fixture.register(&engine);
    let result = search(&engine, &fixture, &targets, "needle", 1);
    assert_eq!(result.hits.len(), 1);
    let hit = &result.hits[0];
    assert_eq!(hit.event_index, 4);
    assert_eq!(hit.event_id.as_deref(), Some("hit-id"));
    assert_eq!(hit.role, "assistant");
    assert!(hit.snippet.contains("😀 NeEdLe"));
    assert_eq!(result.skipped, 0);
    assert!(search(&engine, &fixture, &targets, "正文中文", 2).hits.is_empty(), "相邻消息的首尾不能拼成命中");
    assert_eq!(search(&engine, &fixture, &targets, "文", 3).hits[0].snippet, "正常正文");

    let mut reader = DocumentReader::new().unwrap();
    reader.index(&[
        json!({"type":"agent","agent":{"kind":"task","encrypted":true},"message":{"content":[]}}),
        json!({"type":"agent","agent":{"kind":"result"},"message":{"content":[{"type":"text","text":"needle result"}]}}),
    ]);
    let hit = reader.find(&targets[0], &Finder::new("needle")).unwrap();
    assert_eq!((hit.event_index, hit.role, hit.event_id), (1, "agent", None));
}

#[test]
fn project_and_data_root_isolation_and_unregistered_targets() {
    let first = Fixture::new();
    first.write("one", "aaaa", &[message("needle in first project")]);
    first.write("two", "aaaa", &[message("different content")]);
    let second = Fixture::new();
    second.write("one", "aaaa", &[message("another data root")]);
    let engine = SearchEngine::new(1024);
    let first_targets = first.register(&engine);
    let second_targets = second.register(&engine);
    let result = search(&engine, &first, &first_targets, "needle", 1);
    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.hits[0].session.project_dir, "one");
    assert!(search(&engine, &second, &second_targets, "needle", 2).hits.is_empty());
    let before = first.reads();
    let outside = SessionRef { project_dir: "../outside".into(), session_id: "aaaa".into() };
    assert_eq!(search(&engine, &first, &[outside], "needle", 3).skipped, 1);
    assert_eq!(first.reads(), before);
}

#[test]
fn file_replacement_wal_change_and_deletion_invalidate_cached_text() {
    let fixture = Fixture::new();
    fixture.write("one", "aaaa", &[message("old needle")]);
    let engine = SearchEngine::new(1024);
    let mut catalog = fixture.catalog(true).unwrap();
    let wal = fixture.dir.path().join("fake.db-wal");
    catalog.sessions[0].source_files.push(wal.clone());
    let targets: Vec<_> = catalog.sessions.iter().map(SessionRef::from).collect();
    engine.register(&fixture, &catalog);
    assert_eq!(search(&engine, &fixture, &targets, "old", 1).hits.len(), 1);
    assert_eq!(search(&engine, &fixture, &targets, "needle", 2).hits.len(), 1);
    assert_eq!(fixture.reads(), 1);
    fs::write(&wal, "changed WAL").unwrap();
    assert_eq!(engine.upkeep(&fixture, &catalog.sessions[0]), Upkeep::Rebuild, "WAL 刚更新也应安排重建");
    search(&engine, &fixture, &targets, "needle", 3);
    assert_eq!(fixture.reads(), 2);
    fixture.write("one", "aaaa", &[message("new replacement text")]);
    assert!(search(&engine, &fixture, &targets, "old", 4).hits.is_empty());
    assert_eq!(search(&engine, &fixture, &targets, "replacement", 5).hits.len(), 1);
    fs::remove_file(fixture.file("one", "aaaa")).unwrap();
    let result = search(&engine, &fixture, &targets, "replacement", 6);
    assert_eq!(result.skipped, 1);
    assert!(result.hits.is_empty());
}

#[test]
fn obsolete_search_stops_before_reading_more_sessions() {
    let engine = Arc::new(SearchEngine::new(1024));
    let mut fixture = Fixture::new();
    fixture.write("one", "aaaa", &[message("needle")]);
    fixture.write("one", "bbbb", &[message("needle")]);
    let targets = fixture.register(&engine);
    fixture.on_read = Some(Box::new({
        let engine = engine.clone();
        move || {
            engine.cancel(2);
            Ok(())
        }
    }));
    let result = engine
        .search(&fixture, &targets, "needle", 1, &|_| panic!("cancelled search must not preview"))
        .unwrap();
    assert!(result.cancelled);
    assert!(result.hits.is_empty());
    assert_eq!(fixture.reads(), 1);
    assert_eq!(lock(&engine.documents).bytes(), 0, "过期请求读到的正文不能写入缓存");
    assert!(search(&engine, &fixture, &targets, "needle", 1).cancelled);
    assert_eq!(fixture.reads(), 1);
}

#[test]
fn literal_unicode_queries_preserve_original_snippet_and_blank_search_reads_nothing() {
    let fixture = Fixture::new();
    let text = format!("{}😀İABC [a].* 尾部{}", "前".repeat(100), "后".repeat(100));
    fixture.write("one", "aaaa", &[message(&text)]);
    let engine = SearchEngine::new(2048);
    let targets = fixture.register(&engine);
    assert!(search(&engine, &fixture, &targets, "  ", 1).hits.is_empty());
    assert_eq!(fixture.reads(), 0);
    for (idx, query) in ["i", "abc", "[a].*", "😀"].into_iter().enumerate() {
        let result = search(&engine, &fixture, &targets, query, (idx + 2) as u64);
        assert_eq!(result.hits.len(), 1);
        assert!(result.hits[0].snippet.contains("😀İABC [a].*"));
        assert!(result.hits[0].snippet.starts_with('…'));
        assert!(result.hits[0].snippet.ends_with('…'));
    }
    assert!(engine
        .search(&fixture, &targets, &"中".repeat(257), 10, &|_| {})
        .is_err());
    let serialized = serde_json::to_string(&fixture.catalog(true).unwrap()).unwrap();
    assert!(!serialized.contains("sourceFiles"));
}

#[test]
fn previews_the_first_hit_and_the_first_page_before_the_full_result() {
    let fixture = Fixture::new();
    for index in 0..25 {
        fixture.write("one", &format!("{index:04x}"), &[message("needle")]);
    }
    let engine = SearchEngine::new(1 << 20);
    let targets = fixture.register(&engine);
    let previews = RefCell::new(Vec::new());
    let result = engine
        .search(&fixture, &targets, "needle", 1, &|hits| previews.borrow_mut().push(hits.len()))
        .unwrap();
    assert_eq!(*previews.borrow(), PREVIEW_COUNTS);
    assert_eq!(result.hits.len(), 25);
}

#[test]
fn scopes_over_budget_keep_cached_documents_and_only_replace_idle_ones() {
    let fixture = Fixture::new();
    for id in ["aaaa", "bbbb", "cccc"] {
        fixture.write("one", id, &[message("needle with content")]);
    }
    let unbounded = SearchEngine::new(1 << 20);
    let targets = fixture.register(&unbounded);
    search(&unbounded, &fixture, &targets, "needle", 1);
    let limit = lock(&unbounded.documents).bytes() / 3 * 2;

    let engine = SearchEngine::new(limit);
    fixture.register(&engine);
    let reads = |targets: &[SessionRef], generation| {
        let before = fixture.reads();
        assert_eq!(search(&engine, &fixture, targets, "needle", generation).hits.len(), targets.len());
        assert!(lock(&engine.documents).bytes() <= limit);
        fixture.reads() - before
    };
    assert_eq!(reads(&targets, 1), 3);
    assert_eq!(reads(&targets, 2), 1, "顺序扫描不能把放得下的缓存也挤掉");
    assert_eq!(reads(&targets[2..], 3), 1);
    assert_eq!(reads(&targets[2..], 4), 0, "范围之外的旧缓存可以让位");
}

#[test]
fn warmed_sessions_are_searched_without_reading_and_rebuilt_only_after_changes() {
    let fixture = Fixture::new();
    for id in ["aaaa", "bbbb"] {
        fixture.write("one", id, &[message("needle")]);
    }
    let engine = SearchEngine::new(1 << 20);
    let targets = fixture.register(&engine);
    let upkeep = || -> Vec<_> {
        let sessions = fixture.catalog(true).unwrap().sessions;
        sessions.iter().map(|meta| engine.upkeep(&fixture, meta)).collect()
    };
    assert_eq!(upkeep(), [Upkeep::Build, Upkeep::Build]);
    let mut reader = DocumentReader::new().unwrap();
    for meta in &fixture.catalog(true).unwrap().sessions {
        engine.build(&fixture, meta, &mut reader, &|| false);
    }
    assert_eq!(upkeep(), [Upkeep::Nothing, Upkeep::Nothing]);
    assert_eq!(search(&engine, &fixture, &targets, "needle", 1).hits.len(), 2);
    assert_eq!(fixture.reads(), 2);
    fixture.write("one", "aaaa", &[message("replaced text")]);
    let changed = upkeep();
    assert!(changed.contains(&Upkeep::Rebuild) && changed.contains(&Upkeep::Nothing));
    assert_eq!(search(&engine, &fixture, &targets, "needle", 2).hits.len(), 1);
    assert_eq!(fixture.reads(), 3);
}

#[test]
fn warming_does_not_restore_a_session_removed_while_it_was_read() {
    let engine = Arc::new(SearchEngine::new(1024));
    let mut fixture = Fixture::new();
    fixture.write("one", "aaaa", &[message("needle")]);
    fixture.register(&engine);
    let meta = fixture.catalog(true).unwrap().sessions.remove(0);
    let scope = Scope::of(&fixture);
    fixture.on_read = Some(Box::new({
        let engine = engine.clone();
        move || {
            lock(&engine.catalogs).insert(scope.clone(), LocatedSessions::new());
            Ok(())
        }
    }));
    engine.build(&fixture, &meta, &mut DocumentReader::new().unwrap(), &|| false);
    assert_eq!(fixture.reads(), 1);
    assert_eq!(lock(&engine.documents).bytes(), 0);
}

#[test]
fn warming_yields_to_foreground_requests_and_stops() {
    let fixture = Fixture::new();
    fixture.write("one", "aaaa", &[message("needle")]);
    let engine = SearchEngine::new(1024);
    fixture.register(&engine);
    let foreground = engine.warming.foreground();
    assert!(engine.warming.try_next().is_none());
    drop(foreground);
    assert!(matches!(engine.warming.next(), Some(warm::Task::Index("fixture", _))));
    fixture.register(&engine);
    engine.warming.stop();
    assert!(engine.warming.next().is_none());
}

#[test]
fn warming_skips_failed_rebuilds_but_foreground_search_can_retry() {
    let mut fixture = Fixture::new();
    fixture.write("one", "aaaa", &[message("old")]);
    let engine = SearchEngine::new(1024);
    let targets = fixture.register(&engine);
    let meta = fixture.catalog(true).unwrap().sessions.remove(0);
    let mut reader = DocumentReader::new().unwrap();
    engine.build(&fixture, &meta, &mut reader, &|| false);
    assert!(lock(&engine.documents).bytes() > 0);

    fixture.write("one", "aaaa", &[message("updated")]);
    assert_eq!(engine.upkeep(&fixture, &meta), Upkeep::Rebuild);
    fixture.on_read = Some(Box::new(|| Err("Simulated read failure".into())));
    engine.build(&fixture, &meta, &mut reader, &|| false);
    fixture.register(&engine);
    assert_eq!(lock(&engine.documents).skipped(), 1);
    assert_eq!(engine.upkeep(&fixture, &meta), Upkeep::Nothing, "旧缓存不能触发同一失败版本的重建");

    fixture.on_read = None;
    assert_eq!(search(&engine, &fixture, &targets, "updated", 1).hits.len(), 1);
    assert_eq!(lock(&engine.documents).skipped(), 0, "前台搜索成功后清除失败记录");
    assert_eq!(engine.upkeep(&fixture, &meta), Upkeep::Nothing);
}

#[test]
fn warming_does_not_reread_an_unchanged_session_it_could_not_cache() {
    let fixture = Fixture::new();
    let text: String = (0..400).map(|n| format!("{n} needle ")).collect();
    fixture.write("one", "aaaa", &[message(&text)]);
    let engine = SearchEngine::new(64);
    fixture.register(&engine);
    let meta = || fixture.catalog(true).unwrap().sessions.remove(0);
    assert_eq!(engine.upkeep(&fixture, &meta()), Upkeep::Build);
    engine.build(&fixture, &meta(), &mut DocumentReader::new().unwrap(), &|| false);
    assert_eq!((fixture.reads(), lock(&engine.documents).bytes()), (1, 0));
    assert_eq!(engine.upkeep(&fixture, &meta()), Upkeep::Nothing, "放不下的会话版本不变时不再重读");

    fixture.write("one", "aaaa", &[message(&format!("{text} changed"))]);
    assert_eq!(engine.upkeep(&fixture, &meta()), Upkeep::Rebuild, "版本变化后走限速重建");
    fs::remove_file(fixture.file("one", "aaaa")).unwrap();
    fixture.register(&engine);
    assert_eq!(lock(&engine.documents).skipped(), 0, "移出目录的会话不保留跳过记录");
}

#[test]
fn warming_respects_capacity_for_skipped_sessions_but_can_replace_cached_ones() {
    let fixture = Fixture::new();
    let large: String = (0..400).map(|n| format!("{n} needle ")).collect();
    fixture.write("one", "aaaa", &[message(&large)]);
    fixture.write("one", "bbbb", &[message("needle")]);
    let mut reader = DocumentReader::new().unwrap();
    reader.index(&[message("needle")]);
    let limit = reader.pack().unwrap().size();
    let engine = SearchEngine::new(limit);
    let catalog = fixture.catalog(true).unwrap();
    engine.register(&fixture, &catalog);
    let session = |id: &str| catalog.sessions.iter().find(|meta| meta.session_id == id).unwrap();
    let (skipped, cached) = (session("aaaa"), session("bbbb"));
    engine.build(&fixture, skipped, &mut reader, &|| false);
    engine.build(&fixture, cached, &mut reader, &|| false);
    assert_eq!(lock(&engine.documents).bytes(), limit);

    fixture.write("one", "aaaa", &[message(&format!("{large} changed"))]);
    fixture.write("one", "bbbb", &[message("changed")]);
    fixture.register(&engine);
    assert_eq!(engine.upkeep(&fixture, skipped), Upkeep::Nothing, "没有旧正文可替换时仍受容量限制");
    assert_eq!(engine.upkeep(&fixture, cached), Upkeep::Rebuild, "已有缓存仍可限速重建");

    fs::remove_file(fixture.file("one", "bbbb")).unwrap();
    fixture.register(&engine);
    assert_eq!(engine.upkeep(&fixture, skipped), Upkeep::Rebuild, "空间恢复后对已变更版本限速重建");
}

#[test]
fn late_warming_failure_does_not_mark_a_foreground_success_as_skipped() {
    let engine = Arc::new(SearchEngine::new(1024));
    let mut fixture = Fixture::new();
    fixture.write("one", "aaaa", &[message("needle")]);
    let targets = fixture.register(&engine);
    let meta = fixture.catalog(true).unwrap().sessions.remove(0);
    let key = DocumentKey { scope: Scope::of(&fixture), session: (&meta).into() };
    let version = SourceVersion::of(&meta).unwrap();

    // 在后台读取返回错误之前，模拟前台已成功写入同一版本。
    fixture.on_read = Some(Box::new({
        let engine = engine.clone();
        move || {
            let mut reader = DocumentReader::new()?;
            reader.index(&[message("needle")]);
            lock(&engine.documents).insert(key.clone(), version.clone(), reader.pack()?);
            Err("Simulated late read failure".into())
        }
    }));
    engine.build(&fixture, &meta, &mut DocumentReader::new().unwrap(), &|| false);
    assert_eq!(lock(&engine.documents).skipped(), 0);
    assert_eq!(search(&engine, &fixture, &targets, "needle", 1).hits.len(), 1);
    assert_eq!(fixture.reads(), 1, "前台写入的正文仍可复用");
}

#[test]
fn warming_remembers_the_version_read_before_the_session_changed() {
    let mut fixture = Fixture::new();
    fixture.write("one", "aaaa", &[message("needle")]);
    let engine = SearchEngine::new(1 << 20);
    fixture.register(&engine);
    let meta = fixture.catalog(true).unwrap().sessions.remove(0);
    let mut reader = DocumentReader::new().unwrap();

    engine.build(&fixture, &meta, &mut reader, &|| true);
    assert_eq!(lock(&engine.documents).skipped(), 0, "被前台打断不算未能缓存");
    assert_eq!(engine.upkeep(&fixture, &meta), Upkeep::Build);

    let path = fixture.file("one", "aaaa");
    fixture.on_read = Some(Box::new(move || {
        fs::write(&path, format!("{}\n", message("needle appended while reading"))).unwrap();
        Ok(())
    }));
    engine.build(&fixture, &meta, &mut reader, &|| false);
    assert_eq!(lock(&engine.documents).bytes(), 0);
    assert_eq!(engine.upkeep(&fixture, &meta), Upkeep::Rebuild, "按读取前的版本记录，停止写入后仍会重读");

    fixture.on_read = None;
    engine.build(&fixture, &meta, &mut reader, &|| false);
    assert_eq!(engine.upkeep(&fixture, &meta), Upkeep::Nothing);
    assert_eq!(lock(&engine.documents).skipped(), 0, "缓存成功后清除跳过记录");
}
