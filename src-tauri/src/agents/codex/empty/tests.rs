use super::*;
use crate::agents::deletion::Unchanged;
use rusqlite::Connection as Sqlite;
use serde_json::{json, Value};
use std::io::Write;
use std::time::{Duration, UNIX_EPOCH};

struct Fixture {
    _directory: tempfile::TempDir,
    home: PathBuf,
    root: PathBuf,
    state: Sqlite,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path().canonicalize().unwrap();
        let root = home.join("sessions");
        fs::create_dir_all(root.join("2026/10/27")).unwrap();
        fs::write(home.join("config.toml"), "sqlite_home = \".\"\n").unwrap();
        let state = Sqlite::open(home.join(thread::STATE_DB)).unwrap();
        state.execute_batch("CREATE TABLE threads (
            id TEXT PRIMARY KEY, rollout_path TEXT NOT NULL, cwd TEXT NOT NULL,
            created_at INTEGER DEFAULT 1, updated_at INTEGER DEFAULT 1, has_user_event INTEGER DEFAULT 0,
            first_user_message TEXT, tokens_used INTEGER DEFAULT 0, archived INTEGER DEFAULT 0);
            CREATE TABLE thread_spawn_edges (parent_thread_id TEXT, child_thread_id TEXT);").unwrap();
        Self {
            _directory: directory,
            home,
            root,
            state,
        }
    }

    fn log(&self, n: u8, extension: &str, edit: impl FnOnce(&mut Value)) -> (String, PathBuf) {
        let id = id(n);
        let path = self.root.join(format!(
            "2026/10/27/rollout-2026-10-27T00-00-00-{id}.{extension}"
        ));
        let mut header = json!({"timestamp":"2026-10-27T00:00:00Z", "ordinal":0, "type":"session_meta", "payload":{
            "id":id, "session_id":id, "cwd":self.home, "source":"mcp", "thread_source":"user", "history_mode":"paginated",
            "context_window":{"model_context_window": 128000},
            "base_instructions":{"text":"The initialization can contain system instructions."}
        }});
        edit(&mut header);
        let bytes = format!("{header}\n");
        let mut file = if extension.ends_with(".zst") {
            let mut file = fs::File::create(&path).unwrap();
            file.write_all(&zstd::stream::encode_all(bytes.as_bytes(), 1).unwrap())
                .unwrap();
            file
        } else {
            let mut file = fs::File::create(&path).unwrap();
            file.write_all(bytes.as_bytes()).unwrap();
            file
        };
        file.flush().unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(60))
            .unwrap();
        let indexed = if extension.ends_with(".zst") {
            path.with_extension("")
        } else {
            path.clone()
        };
        self.state
            .execute(
                "INSERT OR IGNORE INTO threads (id,rollout_path,cwd) VALUES (?1,?2,?3)",
                rusqlite::params![id, indexed.to_str(), self.home.to_str()],
            )
            .unwrap();
        (id, path)
    }

    fn preview(&self) -> Vec<EmptySessionTarget> {
        empty::preview(&self.home)
            .unwrap()
            .targets
            .into_iter()
            .map(|row| row.target)
            .collect()
    }
}

fn id(n: u8) -> String {
    format!("019a2856-2000-7000-8000-{n:012x}")
}

fn append(path: &Path, tail: &str) {
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(tail.as_bytes()).unwrap();
    // Backdate mtime to ensure the test exercises content/revision checks, not just the age cutoff.
    file.set_modified(UNIX_EPOCH + Duration::from_secs(60))
        .unwrap();
}

#[test]
fn only_indexed_standalone_header_only_logs_enter_the_preview() {
    let f = Fixture::new();
    f.log(1, "jsonl", |_| {});
    f.log(2, "jsonl.zst", |_| {});
    for (n, tail) in [
        (3, "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"keep this\"}]}}\n"),
        (4, "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"keep this\"}}\n"),
        (5, "{\"type\":\"event_msg\",\"payload\":{\"type\":\"error\"}}\n"),
        (6, "{\"type\":\"future_activity\",\"payload\":{}}\n"),
        (7, "{\"type\":\"response_item\""),
    ] {
        let (_, path) = f.log(n, "jsonl", |_| {});
        append(&path, tail);
    }
    // Both files can resolve to one session, but cleanup may not assume one is redundant.
    f.log(8, "jsonl", |_| {});
    f.log(8, "jsonl.zst", |header| {
        header["payload"]["base_instructions"] = json!({"text":"different copy"})
    });
    f.log(9, "jsonl", |_| {});
    f.log(10, "jsonl", |header| {
        header["payload"]["forked_from_id"] = json!(id(9))
    });
    let (_, recent) = f.log(11, "jsonl", |_| {});
    fs::File::open(recent)
        .unwrap()
        .set_modified(std::time::SystemTime::now())
        .unwrap();
    f.log(12, "jsonl", |_| {});
    f.state
        .execute(
            "UPDATE threads SET first_user_message = 'Stored message' WHERE id = ?1",
            [id(12)],
        )
        .unwrap();
    f.log(13, "jsonl", |_| {});
    f.state
        .execute("DELETE FROM threads WHERE id = ?1", [id(13)])
        .unwrap();
    let (_, blank) = f.log(14, "jsonl", |_| {});
    fs::write(blank, "").unwrap();
    f.log(15, "jsonl", |h| {
        h["payload"]["unrecognized_field"] = json!("unknown significance")
    });
    f.log(16, "jsonl", |h| h["payload"]["session_id"] = json!(id(18)));
    let (_, archived) = f.log(17, "jsonl", |_| {});
    let archive = storage::archived_root(&f.root);
    fs::create_dir_all(&archive).unwrap();
    fs::rename(&archived, archive.join(archived.file_name().unwrap())).unwrap();
    f.log(18, "jsonl", |_| {});
    f.log(19, "jsonl", |h| {
        h["payload"]["attached_to_thread_id"] = json!(id(20))
    });
    f.log(20, "jsonl", |_| {});

    assert_eq!(
        f.preview()
            .into_iter()
            .map(|p| p.session.session_id)
            .collect::<HashSet<_>>(),
        HashSet::from([id(1), id(2)])
    );
}

#[test]
fn final_guard_preserves_sessions_changed_after_preview_even_after_usage_save() {
    let f = Fixture::new();
    for n in 1..=6 {
        f.log(n, "jsonl", |_| {});
    }
    let requests = f.preview();
    assert_eq!(requests.len(), 6);
    let reviewed = requests
        .iter()
        .map(|target| (&target.session, target))
        .collect();
    let sessions: Vec<_> = requests
        .iter()
        .map(|target| target.session.clone())
        .collect();
    let index = Index::scan(&f.root).unwrap();
    let scopes: Vec<_> = sessions
        .iter()
        .map(|session| (session, index.scope(session).unwrap()))
        .collect();
    let queue = Sqlite::open(f.home.join("queue_1.sqlite")).unwrap();
    queue
        .execute_batch("CREATE TABLE queued_items (thread_id TEXT)")
        .unwrap();
    let history = Sqlite::open(f.home.join(super::super::HISTORY_DB)).unwrap();
    history.execute_batch("CREATE TABLE thread_turns (thread_id TEXT); CREATE TABLE thread_items (thread_id TEXT)").unwrap();
    let mut outcome = Outcome::new(&sessions, &|_| {});
    let mut sent = Vec::new();
    run(
        &f.home,
        &scopes,
        &mut Kept {
            append_on_final_usage_check: scopes
                .iter()
                .find(|(s, _)| s.session_id == id(6))
                .unwrap()
                .1
                .targets[0]
                .files[0]
                .clone(),
        },
        &mut outcome,
        Guard::Empty(&reviewed),
        |target, ready| {
            let id = &target.session.session_id;
            let path = &target.files[0];
            if *id == self::id(1) {
                // Unrelated history can still be written while the batch is running.
                history
                    .execute("INSERT INTO thread_items VALUES (?1)", [self::id(99)])
                    .unwrap();
            } else if *id == self::id(2) {
                append(path, "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\"}}\n");
            } else if *id == self::id(3) {
                f.state
                    .execute(
                        "INSERT INTO thread_spawn_edges VALUES (?1, ?2)",
                        [id, &self::id(10)],
                    )
                    .unwrap();
            } else if *id == self::id(4) {
                queue
                    .execute("INSERT INTO queued_items VALUES (?1)", [id])
                    .unwrap();
            } else if *id == self::id(5) {
                history
                    .execute("INSERT INTO thread_items VALUES (?1)", [id])
                    .unwrap();
            }
            ready()?;
            sent.push(id.clone());
            fs::remove_file(path).unwrap();
            Ok(())
        },
    );
    let outcome = outcome.finish();
    assert_eq!(sent, [id(1)]);
    assert_eq!(outcome.removed.len(), 1);
    assert_eq!(outcome.failures.len(), 5);
    for (session, scope) in scopes.into_iter().filter(|(s, _)| s.session_id != id(1)) {
        assert!(
            scope.targets[0].files[0].is_file(),
            "Changed session was not preserved: {session:?}"
        );
    }
}

struct Kept {
    append_on_final_usage_check: PathBuf,
}
impl PreserveUsage for Kept {
    fn save(&mut self, paths: &[PathBuf]) -> Result<Unchanged, String> {
        assert_eq!(
            paths.len(),
            1,
            "Only the selected rollout should be tracked for empty cleanup"
        );
        assert!(paths[0].extension().is_some_and(|ext| ext == "jsonl"));
        let change = (paths[0] == self.append_on_final_usage_check).then(|| paths[0].clone());
        Ok(Box::new(move || {
            if let Some(path) = &change {
                append(path, "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"Arrived during the usage check\"}}\n");
            }
            Ok(())
        }))
    }
}
