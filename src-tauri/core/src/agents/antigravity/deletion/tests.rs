use super::*;
use crate::agents::antigravity::{annotations, empty};
use crate::agents::{deletion::{EmptySessionTarget, SessionDeletion, Unchanged}, escape_path_id};
use rusqlite::Connection;
use std::{fs, os::unix::fs::{symlink, PermissionsExt}, time::{Duration, SystemTime}};

const PARENT: &str = "10000000-0000-0000-0000-000000000001";
const CHILD: &str = "10000000-0000-0000-0000-000000000002";
const OTHER: &str = "10000000-0000-0000-0000-000000000003";
const DESKTOP: &str = "10000000-0000-0000-0000-000000000004";
const DUPLICATE: &str = "10000000-0000-0000-0000-000000000005";

struct Fixture {
    home: tempfile::TempDir,
    roots: [PathBuf; 2],
}

impl Fixture {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let roots = [CLI_DATA_ROOT, ".gemini/antigravity"].map(|relative| {
            let root = home.path().join(relative).join("conversations");
            fs::create_dir_all(&root).unwrap();
            root.canonicalize().unwrap()
        });
        Self { home, roots }
    }

    fn conversation(&self, root: usize, id: &str) -> PathBuf {
        let path = self.roots[root].join(format!("{id}.db"));
        Connection::open(&path).unwrap().execute_batch(
            "CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, metadata BLOB, step_payload BLOB);
             CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);
             CREATE TABLE executor_metadata (idx INTEGER PRIMARY KEY, data BLOB);
             CREATE TABLE battle_mode_infos (idx INTEGER PRIMARY KEY, data BLOB);
             CREATE TABLE parent_references (idx INTEGER PRIMARY KEY, data BLOB);
             CREATE TABLE trajectory_meta (trajectory_id TEXT, cascade_id TEXT, trajectory_type INTEGER, source INTEGER);
             CREATE TABLE trajectory_metadata_blob (id TEXT, data BLOB);"
        ).unwrap();
        path
    }

    /// 已登记索引、超过 24 小时未更新的空会话。两段 SQL 分别修改会话库和索引。
    fn empty(&self, id: &str, sql: &str, index_sql: &str) -> PathBuf {
        let path = self.conversation(0, id);
        // 元数据只含创建时间（字段 2，1 秒）。
        Connection::open(&path).unwrap().execute_batch(&format!(
            "INSERT INTO trajectory_meta VALUES ('trajectory-of-{id}', '{id}', 4, 1);
             INSERT INTO trajectory_metadata_blob VALUES ('main', X'12020801'); {sql}"
        )).unwrap();
        self.edit_index(&format!("INSERT INTO conversation_summaries (conversation_id) VALUES ('{id}'); {index_sql}"));
        make_old(&path);
        path
    }

    fn index(&self) {
        let conn = Connection::open(summaries::path(&self.roots[0])).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY, title TEXT NOT NULL DEFAULT '',
             preview TEXT NOT NULL DEFAULT '', workspace_uris TEXT NOT NULL DEFAULT '[]',
             last_modified_time DATETIME DEFAULT '0001-01-01 00:00:00+00:00',
             last_user_input_time DATETIME DEFAULT '0001-01-01 00:00:00+00:00',
             last_user_input_step_index INTEGER DEFAULT -1, step_count INTEGER DEFAULT 0,
             status TEXT DEFAULT 'CASCADE_RUN_STATUS_IDLE', not_fully_idle INTEGER DEFAULT 0,
             parent_conversation_id TEXT DEFAULT '', nesting_depth INTEGER DEFAULT 0,
             agent_name TEXT DEFAULT '', battle_id TEXT DEFAULT '', group_id TEXT DEFAULT '');
             CREATE TABLE conversation_parents (conversation_id TEXT PRIMARY KEY, parent_id TEXT NOT NULL);"
        ).unwrap();
        for (id, project, parent) in [(PARENT, "/fixture/main", None), (CHILD, "/fixture/child", Some(PARENT))] {
            conn.execute("INSERT INTO conversation_summaries (conversation_id, title, workspace_uris,
                last_modified_time, parent_conversation_id, nesting_depth) VALUES (?1,'Fixture',?2,NULL,?3,?4)",
                rusqlite::params![id, serde_json::json!([format!("file://{project}")]).to_string(), parent, u8::from(parent.is_some())]).unwrap();
        }
    }

    fn edit_index(&self, sql: &str) {
        Connection::open(summaries::path(&self.roots[0])).unwrap().execute_batch(sql).unwrap();
    }

    fn flag(&self, name: &str, value: &str) {
        fs::write(self.home.path().join(name), value).unwrap();
    }

    fn cli(&self) -> PathBuf {
        let path = self.home.path().join("fake-agy");
        fs::write(&path, r#"#!/bin/sh
set -eu
[ "$1" = conversations ] && [ "$2" = clean ]
flag="$3"
shift 3
[ "$#" -gt 0 ]
printf '%s %s\n' "$flag" "$*" >> "$HOME/invocations"
if [ "$flag" = --dry-run ]; then
  if [ -f "$HOME/during-preview" ]; then . "$HOME/during-preview"; fi
  active=$(cat "$HOME/active" 2>/dev/null || true)
  if [ -f "$HOME/active" ] && [ -z "$active" ]; then
    printf 'No conversations matched.\nSkipped 1 active conversation(s) currently open in another process.\n'
    exit 0
  fi
  for id do
    if [ "$id" != "$active" ]; then printf '  %s  8.0 KB\n' "$id"; fi
  done
  if [ -n "$active" ]; then printf 'Skipped 1 active conversation(s) currently open in another process.\n'; fi
  if [ -f "$HOME/extra" ]; then printf '  │  └─ %s  8.0 KB  2026-12-17  subagent  extra\n' "$(cat "$HOME/extra")"; fi
  printf 'Dry run only; no changes made.\n'
elif [ "$flag" = --yes ]; then
  keep=$(cat "$HOME/keep" 2>/dev/null || true)
  for id do
    if [ "$id" != "$keep" ]; then
      rm "$HOME/.gemini/antigravity-cli/conversations/$id.db"
    fi
  done
  if [ -n "$keep" ]; then printf 'Skipped 1 active conversation(s) currently open in another process.\n'; fi
else
  exit 2
fi
"#).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    fn invocations(&self) -> Vec<String> {
        fs::read_to_string(self.home.path().join("invocations")).unwrap_or_default()
            .lines().map(str::to_owned).collect()
    }

    fn delete(&self, bin: &Path, sessions: &[SessionRef], preserve: &mut Recorder) -> SessionDeletion {
        settle(sessions, |outcome| delete(bin, self.home.path(), &self.roots, sessions, preserve, outcome))
    }

    fn preview_empty(&self) -> Vec<EmptySessionTarget> {
        let mut targets: Vec<_> = empty::preview(self.home.path(), &self.roots).unwrap()
            .targets.into_iter().map(|item| item.target).collect();
        targets.sort_by(|a, b| a.session.session_id.cmp(&b.session.session_id));
        targets
    }

    fn delete_empty(&self, targets: &[EmptySessionTarget], preserve: &mut Recorder) -> SessionDeletion {
        let sessions: Vec<_> = targets.iter().map(|target| target.session.clone()).collect();
        settle(&sessions, |outcome| {
            empty::delete(&self.cli(), self.home.path(), &self.roots, targets, preserve, outcome)
        })
    }
}

fn settle(sessions: &[SessionRef], run: impl FnOnce(&mut Outcome<'_>) -> Result<(), String>) -> SessionDeletion {
    let progress = std::cell::RefCell::new(Vec::new());
    let report = |count| progress.borrow_mut().push(count);
    let mut outcome = Outcome::new(sessions, &report);
    if let Err(error) = run(&mut outcome) {
        outcome.fail_rest(&error);
    }
    assert_eq!(*progress.borrow(), (1..=sessions.len()).collect::<Vec<_>>());
    outcome.finish()
}

fn make_old(path: &Path) {
    fs::File::open(path).unwrap().set_modified(SystemTime::now() - Duration::from_secs(48 * 60 * 60)).unwrap();
}

fn empty_id(number: usize) -> String {
    format!("20000000-0000-0000-0000-{number:012}")
}

fn session(id: &str, cwd: Option<&str>) -> SessionRef {
    SessionRef { session_id: id.into(), project_dir: cwd.map(escape_path_id).unwrap_or_else(|| "-unknown".into()) }
}

#[derive(Default)]
struct Recorder {
    paths: Vec<Vec<PathBuf>>,
    save_error: bool,
    changed: bool,
}

impl PreserveUsage for Recorder {
    fn save(&mut self, targets: &[PathBuf]) -> Result<Unchanged, String> {
        assert!(targets.iter().all(|path| path.is_file()));
        self.paths.push(targets.to_vec());
        if self.save_error {
            return Err("fixture: usage could not be saved".into());
        }
        let changed = self.changed;
        Ok(Box::new(move || if changed { Err("fixture: usage changed".into()) } else { Ok(()) }))
    }
}

#[test]
fn availability_requires_the_configured_cli_directory_and_executable() {
    let fixture = Fixture::new();
    let root = managed_root(fixture.home.path(), &fixture.roots);
    assert_eq!(root.as_ref(), Some(&fixture.roots[0]));
    assert!(managed_root(fixture.home.path(), &fixture.roots[1..]).is_none());
    assert_eq!(policy(root.as_deref(), None), DeletePolicy::ReadOnly);
    assert_eq!(policy(None, Some(&fixture.cli())), DeletePolicy::ReadOnly);
    assert_eq!(policy(root.as_deref(), Some(&fixture.cli())), DeletePolicy::Permanent);

    let invalid = ["", "10000000", "--yes", "../10000000", "10000000_0000-0000-0000-000000000001"];
    assert!(invalid.into_iter().all(|id| !valid_id(id)));
}

#[test]
fn batch_saves_parent_and_child_before_one_exact_command_and_reports_partial_results() {
    let fixture = Fixture::new();
    let parent = fixture.conversation(0, PARENT);
    let child = fixture.conversation(0, CHILD);
    let active = fixture.conversation(0, OTHER);
    let desktop = fixture.conversation(1, DESKTOP);
    let duplicate = [fixture.conversation(0, DUPLICATE), fixture.conversation(1, DUPLICATE)];
    fixture.index();
    fixture.flag("keep", OTHER);
    let requested = [session(PARENT, Some("/fixture/main")), session(OTHER, None),
        session(DESKTOP, None), session(DUPLICATE, None), session(PARENT, Some("/fixture/wrong"))];
    let mut recorder = Recorder::default();
    let result = fixture.delete(&fixture.cli(), &requested, &mut recorder);
    assert_eq!(recorder.paths, [vec![parent.clone(), child.clone()], vec![active.clone()]]);
    assert_eq!(fixture.invocations(), [
        format!("--dry-run {PARENT} {CHILD} {OTHER}"),
        format!("--yes {PARENT} {CHILD} {OTHER}"),
    ]);
    assert_eq!(result.removed, [requested[0].clone(), session(CHILD, Some("/fixture/child"))]);
    assert_eq!(result.failures.len(), 4);
    for (target, error) in [
        (&requested[1], "退出终端中的 agy"), (&requested[2], "不在 agy 管理的目录中"),
        (&requested[3], "多个 Antigravity 目录"), (&requested[4], "所属项目已变化"),
    ] {
        assert!(result.failures.iter().any(|failure| &failure.session == target && failure.error.contains(error)));
    }
    assert!(!parent.exists() && !child.exists());
    assert!(active.exists() && desktop.exists() && duplicate.iter().all(|path| path.exists()));
}

#[test]
fn refuses_to_delete_if_usage_cannot_be_saved_or_preview_does_not_match() {
    let fixture = Fixture::new();
    let path = fixture.conversation(0, PARENT);
    let bin = fixture.cli();
    let requested = [session(PARENT, None)];
    let result = fixture.delete(&bin, &requested, &mut Recorder { save_error: true, ..Default::default() });
    assert!(result.failures[0].error.contains("could not be saved"));
    assert!(fixture.invocations().is_empty());

    let result = fixture.delete(&bin, &requested, &mut Recorder { changed: true, ..Default::default() });
    assert!(result.failures[0].error.contains("usage changed"));

    fixture.flag("extra", OTHER);
    let result = fixture.delete(&bin, &requested, &mut Recorder::default());
    assert!(result.failures[0].error.contains("预览范围"));
    assert!(path.exists());
    assert_eq!(fixture.invocations(), vec![format!("--dry-run {PARENT}"); 2]);
}

#[test]
fn active_conversation_tells_user_to_exit_its_cli_and_can_be_retried() {
    let fixture = Fixture::new();
    let path = fixture.conversation(0, PARENT);
    let bin = fixture.cli();
    let requested = [session(PARENT, None)];
    fixture.flag("active", "");
    let result = fixture.delete(&bin, &requested, &mut Recorder::default());
    assert!(result.removed.is_empty() && path.exists());
    assert_eq!(fixture.invocations(), [format!("--dry-run {PARENT}")]);
    assert!(result.failures[0].error.contains("退出终端中的 agy"), "{:?}", result.failures);

    fs::remove_file(fixture.home.path().join("active")).unwrap();
    let result = fixture.delete(&bin, &requested, &mut Recorder::default());
    assert!(result.failures.is_empty() && !path.exists());
    assert_eq!(result.removed, requested);
}

#[test]
fn symlinked_index_cannot_mutate_another_source() {
    let fixture = Fixture::new();
    fixture.conversation(0, PARENT);
    let desktop_index = summaries::path(&fixture.roots[1]);
    fs::write(&desktop_index, b"do not touch").unwrap();
    symlink(&desktop_index, summaries::path(&fixture.roots[0])).unwrap();
    let result = fixture.delete(&fixture.cli(), &[session(PARENT, None)], &mut Recorder::default());
    assert!(result.failures[0].error.contains("符号链接"));
    assert!(fixture.invocations().is_empty());
    assert_eq!(fs::read(desktop_index).unwrap(), b"do not touch");
}

#[test]
fn empty_preview_requires_old_idle_unused_and_unrelated_conversations() {
    let fixture = Fixture::new();
    fixture.index();
    let ready = empty_id(1);
    let path = fixture.empty(&ready, "PRAGMA journal_mode = WAL;", "");
    fs::write(path.with_extension("db-wal"), b"").unwrap();

    let kept = [
        ("INSERT INTO steps VALUES (0, 101, X'', X'');", ""),
        ("DROP TABLE executor_metadata;", ""),
        ("UPDATE trajectory_metadata_blob SET data = X'';", ""),
        ("UPDATE trajectory_metadata_blob SET data = X'120208012A06706172656E74';", ""), // 字段 5 为父会话
        ("UPDATE trajectory_meta SET trajectory_type = 22;", ""),
        ("", "UPDATE conversation_summaries SET preview = 'Keep me' WHERE conversation_id = '{id}';"),
        ("", "UPDATE conversation_summaries SET status = 'CASCADE_RUN_STATUS_RUNNING' WHERE conversation_id = '{id}';"),
        ("", "UPDATE conversation_summaries SET workspace_uris = 'broken' WHERE conversation_id = '{id}';"),
        ("", "UPDATE conversation_summaries SET parent_conversation_id = '{id}' WHERE conversation_id = '{child}';"),
        ("", "INSERT INTO conversation_parents VALUES ('side-question', '{id}');"),
    ];
    for (number, (sql, index_sql)) in kept.into_iter().enumerate() {
        let id = empty_id(100 + number);
        fixture.empty(&id, sql, &index_sql.replace("{id}", &id).replace("{child}", CHILD));
    }
    let recent = fixture.empty(&empty_id(200), "", "");
    fs::File::open(recent).unwrap().set_modified(SystemTime::now()).unwrap();
    fixture.empty(&empty_id(201), "", "");
    fixture.conversation(1, &empty_id(201));
    let annotation = annotations::path(&fixture.roots[0], &empty_id(202));
    fixture.empty(&empty_id(202), "", "");
    fs::create_dir_all(annotation.parent().unwrap()).unwrap();
    fs::write(annotation, "title:\"Keep me\"").unwrap();
    let linked = fixture.empty(&empty_id(203), "", "");
    fs::hard_link(linked, fixture.home.path().join("second-link.db")).unwrap();
    // 步骤已提交但只在 WAL 中，主库文件没有变化。
    let pending = fixture.empty(&empty_id(204), "PRAGMA journal_mode = WAL;", "");
    let writer = Connection::open(&pending).unwrap();
    writer.execute_batch("PRAGMA wal_autocheckpoint = 0; INSERT INTO steps VALUES (0, 101, X'', X'');").unwrap();

    // 索引残留记录，但会话只存在于桌面端目录。
    let desktop = fixture.empty(&empty_id(205), "", "");
    fs::rename(&desktop, fixture.roots[1].join(desktop.file_name().unwrap())).unwrap();

    let preview = empty::preview(fixture.home.path(), &fixture.roots).unwrap();
    let ids: Vec<_> = preview.targets.iter().map(|item| item.target.session.session_id.as_str()).collect();
    assert_eq!(ids, [ready]);
    assert!(!preview.catalog.warnings.iter().any(|warning| warning.contains(&empty_id(205))));
}

#[test]
fn empty_delete_rechecks_after_the_cli_preview_and_fails_only_unsafe_conversations() {
    let fixture = Fixture::new();
    fixture.index();
    let ids: Vec<_> = (0..8).map(empty_id).collect();
    let paths: Vec<_> = ids.iter().map(|id| fixture.empty(id, "PRAGMA journal_mode = WAL;", "")).collect();
    let [ready, used, linked, touched, annotated, active, writing, branched] = [0, 1, 2, 3, 4, 5, 6, 7];
    let targets = fixture.preview_empty();
    assert_eq!(targets.len(), ids.len());

    let result = fixture.delete_empty(&targets[..1], &mut Recorder { changed: true, ..Default::default() });
    assert!(result.removed.is_empty() && result.failures[0].error.contains("usage changed"));

    // 名单与请求一致，但 agy 把其中的会话列为子会话。
    fixture.flag("extra", &ids[ready]);
    let result = fixture.delete_empty(&targets[..1], &mut Recorder::default());
    assert!(result.removed.is_empty() && result.failures[0].error.contains("父子关系"));
    fs::remove_file(fixture.home.path().join("extra")).unwrap();

    // 用户确认期间，读取旧会话可能重建零字节 WAL。
    let wal = paths[ready].with_extension("db-wal");
    let _ = fs::remove_file(&wal);
    fs::write(&wal, b"").unwrap();
    Connection::open(&paths[used]).unwrap().execute("INSERT INTO steps VALUES (0, 101, X'', X'')", []).unwrap();
    make_old(&paths[used]);
    fixture.edit_index(&format!("INSERT INTO conversation_parents VALUES ('side-question', '{}');", ids[linked]));
    // 未提交的写入对只读快照不可见，WAL 也仍为零字节。
    let writer = Connection::open(&paths[writing]).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE; INSERT INTO steps VALUES (0, 101, X'', X'');").unwrap();
    assert_eq!(fs::metadata(paths[writing].with_extension("db-wal")).unwrap().len(), 0);
    // 已归档分支在 agy 预览期间出现，来源只记录在分支库中（字段 2 为步骤，字段 6 为父会话）。
    let branch = fixture.conversation(0, OTHER);
    let reference = [&[0x10, 1, 0x32, 36][..], ids[branched].as_bytes()].concat();
    Connection::open(&branch).unwrap().execute("INSERT INTO parent_references VALUES (0, ?1)", [reference]).unwrap();
    let staged = fixture.home.path().join("branch.db");
    fs::rename(&branch, &staged).unwrap();
    fixture.flag("during-preview", &format!(
        "touch '{}'\nmkdir -p \"$HOME/{CLI_DATA_ROOT}/annotations\"\n: > \"$HOME/{CLI_DATA_ROOT}/annotations/{}.pbtxt\"\n\
         echo 'archived:true' > \"$HOME/{CLI_DATA_ROOT}/annotations/{OTHER}.pbtxt\"\nmv '{}' '{}'\n",
        paths[touched].display(), ids[annotated], staged.display(), branch.display(),
    ));
    fixture.flag("active", &ids[active]);

    let mut recorder = Recorder::default();
    let result = fixture.delete_empty(&targets, &mut recorder);
    assert_eq!(recorder.paths, [ready, touched, annotated, active, writing, branched].map(|index| vec![paths[index].clone()]));
    assert_eq!(fixture.invocations(), [
        format!("--dry-run {}", ids[ready]),
        format!("--dry-run {}", ids[ready]),
        format!("--dry-run {}", [ready, touched, annotated, active, writing, branched].map(|index| ids[index].as_str()).join(" ")),
        format!("--yes {}", ids[ready]),
    ]);
    assert_eq!(result.removed, [targets[ready].session.clone()]);
    let mut failed: Vec<_> = result.failures.iter().map(|failure| failure.session.session_id.clone()).collect();
    failed.sort_unstable();
    assert_eq!(failed, ids[1..]);
    for (index, error) in [(active, "退出终端中的 agy"), (writing, "无法锁定"), (branched, "仍为空")] {
        assert!(result.failures.iter().any(|failure| {
            failure.session.session_id == ids[index] && failure.error.contains(error)
        }), "{:?}", result.failures);
    }
    assert!(!paths[ready].exists() && paths[1..].iter().all(|path| path.exists()));
}

#[test]
#[ignore = "需要支持 conversations clean 的 agy；只使用临时 HOME 和合成会话"]
fn official_agy_deletes_only_the_selected_tree_in_a_temporary_home() {
    let fixture = Fixture::new();
    fixture.conversation(0, PARENT);
    fixture.conversation(0, CHILD);
    let unrelated = fixture.conversation(0, OTHER);
    let desktop = fixture.conversation(1, DESKTOP);
    fixture.index();
    let bin = crate::agents::find_executable("agy").expect("agy must be installed");
    let parent = session(PARENT, Some("/fixture/main"));
    let result = fixture.delete(&bin, &[parent.clone()], &mut Recorder::default());
    assert!(result.failures.is_empty(), "{:?}", result.failures);
    assert_eq!(result.removed, [parent, session(CHILD, Some("/fixture/child"))]);
    assert!(summaries::read(&summaries::path(&fixture.roots[0])).unwrap().is_empty());
    assert!(unrelated.exists() && desktop.exists());
}
