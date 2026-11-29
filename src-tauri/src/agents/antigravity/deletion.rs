//! 永久删除委托给 agy；应用只确认范围、保存用量并复核结果。
use super::{summaries, summary, CLI_DATA_ROOT};
use crate::agents::deletion::{DeletePolicy, Outcome, PreserveUsage};
use crate::agents::lineage::{Lineage, Node};
use crate::agents::search::SessionRef;
use crate::agents::{present, verify_within_root, TargetKind};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const ACTIVE_CONVERSATION: &str = "待删会话仍在使用。请退出终端中的 agy，再重试删除。";

pub(super) fn managed_root(home: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    // agy 不读取应用的 ANTIGRAVITY_DATA_DIR。索引与会话目录也必须仍在同一个 CLI 数据根内。
    let data = home.join(CLI_DATA_ROOT);
    if !data.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    let root = data.canonicalize().ok()?.join("conversations");
    (roots.contains(&root) && root.symlink_metadata().is_ok_and(|meta| meta.is_dir())).then_some(root)
}

pub(super) fn policy(root: Option<&Path>, cli: Option<&Path>) -> DeletePolicy {
    if root.is_some() && cli.is_some() { DeletePolicy::Permanent } else { DeletePolicy::ReadOnly }
}

pub(super) fn valid_id(id: &str) -> bool {
    // clean 也接受 ID 前缀；只传完整 UUID，不能让 CLI 替应用猜测目标。
    id.len() == 36 && id.bytes().enumerate().all(|(i, ch)| match i {
        8 | 13 | 18 | 23 => ch == b'-',
        _ => ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch),
    })
}

fn lineage(index: &summaries::Index, sessions: &[SessionRef]) -> Lineage {
    Lineage::new(index.iter().map(|(id, summary)| Node {
        id: id.clone(),
        location: None,
        parents: summary.parent_id.iter().cloned().collect(),
        child: summary.child,
    }).chain(sessions.iter().map(|session| Node {
        id: session.session_id.clone(),
        location: None,
        parents: Vec::new(),
        child: false,
    })))
}

fn verify_sidecars(root: &Path, filename: &str) -> Result<(), String> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let path = root.join(format!("{filename}{suffix}"));
        if present(&path)? {
            verify_within_root(root, &path, TargetKind::File)?;
        }
    }
    Ok(())
}

fn read_index(root: &Path) -> Result<summaries::Index, String> {
    let path = summaries::path(root);
    let data = path.parent().ok_or("无法定位 Antigravity CLI 索引目录")?;
    if present(&path)? {
        verify_within_root(data, &path, TargetKind::File)?;
    }
    verify_sidecars(data, summaries::DATABASE)?;
    summaries::read(&path)
}

fn scope(
    root: &Path,
    roots: &[PathBuf],
    index: &summaries::Index,
    lineage: &Lineage,
    session: &SessionRef,
) -> Result<Vec<(SessionRef, PathBuf)>, String> {
    let mut members = Vec::new();
    for id in lineage.subtree(&session.session_id)? {
        if !valid_id(id) {
            return Err("Antigravity 删除需要完整的会话 UUID".into());
        }
        let filename = format!("{id}.db");
        let path = root.join(&filename);
        if !present(&path)? {
            return Err(format!("会话 {id} 不在 agy 管理的目录中，或文件已不存在"));
        }
        for other in roots.iter().filter(|other| other.as_path() != root) {
            if present(&other.join(&filename))? {
                return Err(format!("会话 {id} 同时出现在多个 Antigravity 目录中，无法确认删除目标"));
            }
        }
        if verify_within_root(root, &path, TargetKind::File)? != path {
            return Err("Antigravity 会话路径已变化，请刷新后重试".into());
        }
        verify_sidecars(root, &filename)?;
        let (mut meta, _) = summary(&path)?;
        summaries::apply(&mut meta, &path, index);
        if id == session.session_id && meta.project_dir != session.project_dir {
            return Err("Antigravity 会话所属项目已变化，请刷新后重试".into());
        }
        members.push((meta.location().session_ref(), path));
    }
    Ok(members)
}

pub(super) fn delete(
    bin: &Path,
    home: &Path,
    roots: &[PathBuf],
    sessions: &[SessionRef],
    preserve: &mut dyn PreserveUsage,
    outcome: &mut Outcome<'_>,
) -> Result<(), String> {
    if sessions.is_empty() {
        return Ok(());
    }
    let root = managed_root(home, roots).ok_or("只有 agy 管理的 Antigravity CLI 会话可删除")?;
    let index = read_index(&root)?;
    let tree = lineage(&index, sessions);
    let mut planned = Vec::new();
    for session in sessions {
        let prepared = scope(&root, roots, &index, &tree, session).and_then(|members| {
            let paths: Vec<_> = members.iter().map(|(_, path)| path.clone()).collect();
            Ok((members, preserve.save(&paths)?))
        });
        match prepared {
            Ok((members, unchanged)) => planned.push((session, members, unchanged)),
            Err(error) => outcome.fail(session, error),
        }
    }
    if planned.is_empty() {
        return Ok(());
    }

    let cli = Cli { bin: std::path::absolute(bin).map_err(|error| format!("无法定位 agy：{error}"))?, home };
    let ids: BTreeSet<_> = planned.iter().flat_map(|(_, members, _)| {
        members.iter().map(|(member, _)| member.session_id.as_str())
    }).collect();
    cli.preview(&ids)?;
    // 预览后再复核关系与日志版本；任何变化都让本次预览失效，不继续执行旧名单。
    if managed_root(home, roots).as_deref() != Some(&root) {
        return Err("Antigravity CLI 会话目录已变化，请刷新后重试".into());
    }
    let index = read_index(&root)?;
    let tree = lineage(&index, sessions);
    for (session, members, unchanged) in &planned {
        if scope(&root, roots, &index, &tree, session)? != *members {
            return Err("Antigravity 子会话范围已变化，请重新确认后删除".into());
        }
        unchanged()?;
    }
    let error = cli.run("--yes", &ids).and_then(|stdout| {
        if skipped_active(&stdout) { Err(ACTIVE_CONVERSATION.into()) } else { Ok(()) }
    }).err();
    for (session, members, _) in planned {
        let mut removed = Vec::new();
        let mut verify_error = None;
        for (member, path) in &members {
            match present(path) {
                Ok(false) => removed.push(member.clone()),
                Ok(true) => {}
                Err(error) => verify_error = Some(error),
            }
        }
        let failure = verify_error.or_else(|| (removed.len() != members.len()).then(|| {
            error.clone().unwrap_or_else(|| "agy 未删除全部指定会话，可能仍有会话正在使用".into())
        }));
        outcome.settle(session, removed, failure);
    }
    Ok(())
}

fn skipped_active(stdout: &str) -> bool {
    stdout.lines().any(|line| {
        line.trim().strip_prefix("Skipped ")
            .and_then(|tail| tail.strip_suffix(" active conversation(s) currently open in another process."))
            .and_then(|count| count.parse::<usize>().ok())
            .is_some_and(|count| count > 0)
    })
}

struct Cli<'a> {
    bin: PathBuf,
    home: &'a Path,
}

impl Cli<'_> {
    fn preview(&self, ids: &BTreeSet<&str>) -> Result<(), String> {
        let stdout = self.run("--dry-run", ids)?;
        let matched: BTreeSet<_> = stdout.lines()
            .filter_map(|line| line.split_whitespace().next())
            .filter(|id| valid_id(id))
            .collect();
        // agy 可能以退出码 0 跳过使用中的会话；这不是版本不兼容，也不能视为已删除。
        if matched != *ids && matched.is_subset(ids) && skipped_active(&stdout) {
            return Err(ACTIVE_CONVERSATION.into());
        }
        if !stdout.lines().any(|line| line.trim() == "Dry run only; no changes made.") || matched != *ids {
            return Err("agy 的预览范围与待删会话不一致，请刷新列表并检查 Antigravity CLI 版本".into());
        }
        Ok(())
    }

    fn run(&self, flag: &str, ids: &BTreeSet<&str>) -> Result<String, String> {
        // 禁止空名单退化为清理模式；清除环境覆盖，固定到已校验的 HOME 和默认 CLI 数据根。
        if ids.is_empty() {
            return Err("没有可删除的 Antigravity 会话".into());
        }
        let output = Command::new(&self.bin)
            .args(["conversations", "clean", flag])
            .args(ids)
            .env_clear()
            .env("HOME", self.home)
            .env("PATH", std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()))
            .current_dir(self.home)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("无法运行 agy：{error}"))?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
        let detail = String::from_utf8_lossy(&output.stderr);
        let detail = detail.trim();
        if detail.is_empty() {
            Err(format!("agy conversations clean 失败（{}）", output.status))
        } else {
            Err(format!("agy conversations clean 失败：{detail}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::{deletion::{SessionDeletion, Unchanged}, escape_path_id};
    use rusqlite::Connection;
    use std::{fs, os::unix::fs::{symlink, PermissionsExt}};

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
                "CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, metadata BLOB, step_payload BLOB);"
            ).unwrap();
            path
        }

        fn index(&self) {
            let conn = Connection::open(summaries::path(&self.roots[0])).unwrap();
            conn.execute_batch(
                "CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY, title TEXT,
                 workspace_uris TEXT, last_modified_time TEXT, parent_conversation_id TEXT, nesting_depth INTEGER);"
            ).unwrap();
            for (id, project, parent) in [(PARENT, "/fixture/main", None), (CHILD, "/fixture/child", Some(PARENT))] {
                conn.execute("INSERT INTO conversation_summaries VALUES (?1,'Fixture',?2,NULL,?3,?4)",
                    rusqlite::params![id, serde_json::json!([format!("file://{project}")]).to_string(), parent, u8::from(parent.is_some())]).unwrap();
            }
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
  if [ -f "$HOME/active" ]; then
    printf 'No conversations matched.\nSkipped 1 active conversation(s) currently open in another process.\n'
    exit 0
  fi
  for id do printf '  %s  8.0 KB\n' "$id"; done
  if [ -f "$HOME/extra" ]; then printf '  %s  8.0 KB\n' "$(cat "$HOME/extra")"; fi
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
            let progress = std::cell::RefCell::new(Vec::new());
            let report = |count| progress.borrow_mut().push(count);
            let mut outcome = Outcome::new(sessions, &report);
            if let Err(error) = delete(bin, self.home.path(), &self.roots, sessions, preserve, &mut outcome) {
                outcome.fail_rest(&error);
            }
            assert_eq!(*progress.borrow(), (1..=sessions.len()).collect::<Vec<_>>());
            outcome.finish()
        }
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
}
