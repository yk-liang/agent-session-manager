use super::*;
use std::io::Cursor;
use std::sync::{Arc, Mutex};

/// 记录发给 App Server 的请求。
#[derive(Clone, Default)]
struct Sent(Arc<Mutex<Vec<u8>>>);

impl Write for Sent {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Sent {
    fn requests(&self) -> Vec<Value> {
        Cursor::new(self.0.lock().unwrap().clone())
            .lines()
            .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
            .collect()
    }
}

fn server(responses: &[u8]) -> (AppServer, Sent) {
    let sent = Sent::default();
    (AppServer::over(Path::new("codex"), sent.clone(), Cursor::new(responses.to_vec())), sent)
}

const THREAD: &[u8] = b"{\"id\":1,\"result\":{\"thread\":{\"id\":\"test-thread\",\"cwd\":\"/tmp/project\"}}}\n";

#[test]
fn mutations_use_the_verified_thread_and_ignore_notifications() {
    for (action, method) in [
        (ThreadAction::Archive, "thread/archive"),
        (ThreadAction::Unarchive, "thread/unarchive"),
        (ThreadAction::Delete, "thread/delete"),
    ] {
        let (mut server, sent) = server(&[THREAD, b"{\"method\":\"thread/archived\",\"params\":{}}\n{\"id\":2,\"result\":{}}\n"].concat());
        server.read_thread(&escape_cwd("/private/tmp/project"), "test-thread").unwrap();
        server.mutate(action, "test-thread").unwrap();
        let sent = sent.requests();
        assert_eq!(sent.iter().map(|row| row["method"].as_str().unwrap()).collect::<Vec<_>>(), ["thread/read", method]);
        assert_eq!(sent[1]["params"]["threadId"], "test-thread");
    }
}

#[test]
fn rejects_a_mismatched_project_before_a_mutation() {
    let (mut server, _) = server(b"{\"id\":1,\"result\":{\"thread\":{\"id\":\"test-thread\",\"cwd\":\"/tmp/other\"}}}\n");
    let result = server.read_thread(&escape_cwd("/tmp/project"), "test-thread");
    assert!(matches!(result, Err(UpdateError::Operation(message)) if message.contains("所属项目")));
}

#[test]
fn cleanup_requires_an_unloaded_thread_and_an_absolute_rollout_path() {
    for (status, path, expected) in [
        (json!({"type":"notLoaded"}), json!("/tmp/rollout.jsonl"), true),
        (json!({"type":"active"}), json!("/tmp/rollout.jsonl"), false),
        (json!(null), json!("/tmp/rollout.jsonl"), false),
        (json!({"type":"notLoaded"}), json!("relative/rollout.jsonl"), false),
        (json!({"type":"notLoaded"}), json!(null), false),
    ] {
        let response = json!({"id":1, "result":{"thread":{
            "id":"test-thread", "cwd":"/tmp/project", "status":status, "path":path,
        }}});
        let (mut server, sent) = server(format!("{response}\n").as_bytes());
        assert_eq!(server.read_unloaded_thread(&escape_cwd("/tmp/project"), "test-thread").is_ok(), expected);
        assert_eq!(sent.requests()[0]["method"], "thread/read");
    }
}

#[test]
fn only_an_explicitly_unsupported_mutation_can_try_another_runtime() {
    let run = |reply: &[u8]| {
        let (mut server, _) = server(&[THREAD, reply].concat());
        server.read_thread(&escape_cwd("/tmp/project"), "test-thread").unwrap();
        server.mutate(ThreadAction::Delete, "test-thread")
    };
    assert!(matches!(run(b"{\"id\":2,\"error\":{\"code\":-32601}}\n"), Err(UpdateError::Unavailable(_))));
    assert!(matches!(
        run(b"{\"id\":2,\"error\":{\"code\":-32603,\"message\":\"Deletion failed\"}}\n"),
        Err(UpdateError::Operation(_))
    ));
    assert!(matches!(run(b""), Err(UpdateError::Operation(_))));
}

#[test]
#[ignore = "需要本机有支持归档和永久删除的 Codex App Server"]
fn local_app_server_moves_and_deletes_a_temporary_rollout() {
    use std::fs;
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().canonicalize().unwrap();
    let root = home.join("sessions");
    let day = root.join("2026/10/27");
    fs::create_dir_all(&day).unwrap();
    let id = "019a2856-2000-7000-8000-000000000001";
    let name = format!("rollout-2026-10-27T00-00-00-{id}.jsonl");
    let active = day.join(&name);
    let archived = super::super::storage::archived_root(&root).join(&name);
    let header = json!({
        "timestamp": "2026-10-27T00:00:00Z", "type": "session_meta",
        "payload": {"id": id, "timestamp": "2026-10-27T00:00:00Z", "cwd": home,
            "source": "cli", "originator": "codex_cli_rs", "cli_version": "0.170.0",
            "model_provider": "openai"}
    });
    let message = super::super::history_tests::message(1, "user", "Archive test");
    fs::write(&active, format!("{header}\n{message}\n")).unwrap();

    let project = escape_cwd(home.to_str().unwrap());
    let update = |action| update(&home, action, &project, id).unwrap();
    update(ThreadAction::Archive);
    assert!(!active.exists());
    assert!(archived.is_file());
    assert!(
        super::super::read_session_in(&root, id)
            .unwrap()
            .meta
            .archived
    );

    update(ThreadAction::Unarchive);
    assert!(active.is_file());
    assert!(!archived.exists());
    assert!(
        !super::super::read_session_in(&root, id)
            .unwrap()
            .meta
            .archived
    );

    update(ThreadAction::Archive);
    // 模拟压缩已替换原日志，但 App Server 的索引仍记录 .jsonl。
    let compressed = archived.with_extension("jsonl.zst");
    let bytes = fs::read(&archived).unwrap();
    fs::write(&compressed, zstd::stream::encode_all(bytes.as_slice(), 0).unwrap()).unwrap();
    fs::remove_file(&archived).unwrap();
    let children = [
        ("019a2856-2000-7000-8000-000000000002", id),
        (
            "019a2856-2000-7000-8000-000000000003",
            "019a2856-2000-7000-8000-000000000002",
        ),
    ];
    for (child, parent) in children {
        let mut header = header.clone();
        header["payload"]["id"] = json!(child);
        header["payload"]["source"] =
            json!({"subagent":{"thread_spawn":{"parent_thread_id":parent,"depth":1}}});
        header["payload"]["parent_thread_id"] = json!(parent);
        let child_path =
            archived.with_file_name(format!("rollout-2026-10-27T00-00-00-{child}.jsonl"));
        fs::write(child_path, format!("{header}\n{message}\n")).unwrap();
    }
    let request = crate::agents::search::SessionRef { project_dir: project.clone(), session_id: id.into() };
    let requests = [request];
    let progress = |_: usize| {};
    let mut outcome = crate::agents::deletion::Outcome::new(&requests, &progress);
    super::super::deletion::delete(&home, &requests, &mut Kept, &mut outcome).unwrap();
    let result = outcome.finish();
    assert!(result.failures.is_empty(), "{:?}", result.failures);
    assert_eq!(result.removed.len(), 3);
    assert!(!compressed.exists());
    assert!(super::super::read_session_in(&root, id).is_err());
}

#[test]
#[ignore = "需要本机 Codex App Server；只在临时数据目录中运行"]
fn local_empty_cleanup_keeps_a_running_clients_thread_and_a_new_message() {
    use std::fs;

    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().canonicalize().unwrap();
    fs::write(
        home.join("config.toml"),
        format!("sqlite_home = {}\n", json!(home)),
    )
    .unwrap();
    let day = home.join("sessions/2020/10/27");
    fs::create_dir_all(&day).unwrap();
    let seed = |n| {
        let id = format!("019a2856-2000-7000-8000-{n:012x}");
        let path = day.join(format!("rollout-2020-10-27T00-00-00-{id}.jsonl"));
        let header = json!({"type":"session_meta", "timestamp":"2020-10-27T00:00:00Z", "payload":{
            "id":id, "timestamp":"2020-10-27T00:00:00Z", "cwd":home, "source":"cli",
            "originator":"codex_cli_rs", "cli_version":"0.170.0", "model_provider":"openai"
        }});
        let mut file = fs::File::create(&path).unwrap();
        writeln!(file, "{header}").unwrap();
        file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(60))
            .unwrap();
        (id, path)
    };
    let (busy, busy_path) = seed(1);
    let (_, idle_path) = seed(2);
    let (_, changed_path) = seed(3);
    let mut owner = Connection::open(&home, &|_| Ok(()), None, true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let preview = loop {
        let preview = super::super::empty::preview(&home).unwrap();
        if preview.targets.len() == 3 {
            break preview;
        }
        assert!(
            Instant::now() < deadline,
            "Codex did not index the three fixture threads: {:?}",
            preview.catalog.warnings
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    owner
        .run(|server| {
            server
                .request("thread/resume", json!({"threadId":busy,"cwd":home}))
                .map_err(ResponseError::preflight)
        })
        .unwrap();
    let prior = fs::read(&busy_path).unwrap();
    let mut changed = fs::OpenOptions::new().append(true).open(&changed_path).unwrap();
    let message = super::super::history_tests::message(1, "user", "Arrived after preview");
    writeln!(changed, "{message}").unwrap();
    drop(changed);

    let targets: Vec<_> = preview.targets.into_iter().map(|row| row.target).collect();
    let requests: Vec<_> = targets.iter().map(|row| row.session.clone()).collect();
    let mut outcome = crate::agents::deletion::Outcome::new(&requests, &|_| {});
    super::super::deletion::delete_empty(&home, &targets, &mut Kept, &mut outcome).unwrap();
    let result = outcome.finish();
    assert_eq!(result.removed.len(), 1, "{:?}", result.failures);
    assert_eq!(result.failures.len(), 2);
    assert!(!idle_path.exists());
    assert_eq!(fs::read(&busy_path).unwrap(), prior);
    assert!(fs::read_to_string(&changed_path)
        .unwrap()
        .contains("Arrived after preview"));
    let project = escape_cwd(home.to_str().unwrap());
    owner.run(|server| server.read_thread(&project, &busy)).unwrap();
}

struct Kept;

impl crate::agents::deletion::PreserveUsage for Kept {
    fn save(&mut self, _: &[PathBuf]) -> Result<crate::agents::deletion::Unchanged, String> {
        Ok(Box::new(|| Ok(())))
    }
}
