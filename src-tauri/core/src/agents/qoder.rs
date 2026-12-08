//! 两版 Qoder 共用 JSONL 解析，标题、配置和会话操作始终使用所属版本的数据根。
//! 配置方案快照事务见 `profiles.rs`。

use std::path::{Path, PathBuf};

use super::claude_family::{self, FamilyOptions};
use super::deletion::{EmptySessionCleanup, Outcome, PreserveUsage};
use super::{shell_quote, AgentSource, ConfigFile, SessionDetail};

mod cli;
mod desktop;
mod empty;
mod grouping;

const OPTS: FamilyOptions = FamilyOptions::QODER;

pub struct QoderSource {
    id: &'static str,
    name: &'static str,
    root: PathBuf,
    desktop_db: Option<PathBuf>,
}

pub fn editions() -> [QoderSource; 2] {
    editions_in(&dirs::home_dir().unwrap_or_default(), dirs::config_dir().as_deref())
}

pub(crate) fn editions_in(home: &Path, config: Option<&Path>) -> [QoderSource; 2] {
    [
        ("qoder", "Qoder", ".qoder", "com.qoder.app.stable"),
        ("qoder-cn", "Qoder CN", ".qoder-cn", "com.qodercn.app.stable"),
    ].map(|(id, name, folder, app)| QoderSource {
        id, name,
        root: home.join(folder),
        desktop_db: config.map(|base| base.join(app).join("main.sqlite")),
    })
}

impl QoderSource {
    fn projects_dir(&self) -> PathBuf {
        self.root.join("projects")
    }

    fn cli(&self) -> Option<PathBuf> {
        // 某些桌面安装只有分发脚本。后续检查 --help，以实际启动器公布的选项为准。
        let (binary, launchers): (&str, &[&str]) = match self.id {
            "qoder-cn" => ("qoderclicn", &["qodercn", "qoder-cn"]),
            _ => ("qodercli", &["qoder"]),
        };
        let local = self.root.join("bin").join(binary).join(binary);
        super::find_executable(binary)
            .or_else(|| super::is_executable(&local).then_some(local))
            .or_else(|| launchers.iter().find_map(|name| {
                let entry = self.root.join("entry").join(name);
                super::is_executable(&entry).then_some(entry).or_else(|| super::find_executable(name))
            }))
    }
}

fn load_catalog(
    root: &Path,
    desktop_db: Option<&Path>,
    include_empty: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<super::Catalog, String> {
    let mut catalog = claude_family::catalog(&root.join("projects"), OPTS, include_empty, cancelled)?;
    super::check_catalog_cancelled(cancelled)?;
    desktop::apply(desktop_db, &mut catalog.sessions, &mut catalog.warnings);
    if let Some(home) = root.parent() {
        grouping::apply(&mut catalog, home);
    }
    Ok(catalog)
}

fn load_session(
    root: &Path,
    desktop_db: Option<&Path>,
    project_dir: &str,
    session_id: &str,
) -> Result<SessionDetail, String> {
    let mut detail =
        claude_family::read_session(&root.join("projects"), project_dir, session_id, OPTS)?;
    desktop::apply(
        desktop_db,
        std::slice::from_mut(&mut detail.meta),
        &mut detail.warnings,
    );
    Ok(detail)
}

impl AgentSource for QoderSource {
    fn id(&self) -> &'static str {
        self.id
    }
    fn display_name(&self) -> &'static str {
        self.name
    }
    fn is_installed(&self) -> bool {
        self.projects_dir().is_dir()
    }
    fn data_dir(&self) -> Option<PathBuf> {
        Some(self.root.clone())
    }
    fn watch_paths(&self) -> super::AgentWatchPaths {
        claude_family::watch_paths()
    }
    fn watch_locations(&self) -> Vec<(PathBuf, super::AgentWatchPaths)> {
        let mut locations = vec![(self.root.clone(), self.watch_paths())];
        if let Some(parent) = self.desktop_db.as_ref().and_then(|db| db.parent()) {
            locations.push((parent.to_path_buf(), super::AgentWatchPaths {
                root_files: vec!["main.sqlite", "main.sqlite-wal"],
                ..Default::default()
            }));
        }
        locations
    }
    fn resume_capabilities(&self) -> (bool, bool) {
        let Some(cli) = self.cli() else { return (false, false) };
        cli::resume_capabilities(&cli)
    }
    fn scan_catalog(
        &self,
        filter: crate::agents::CatalogFilter,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<super::Catalog, String> {
        // 未安装的版本在合并目录中贡献零条记录；权限与其他读取错误仍交给目录诊断。
        if self.projects_dir().metadata().is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) {
            return Ok(super::assemble_catalog(Vec::new()));
        }
        load_catalog(
            &self.root,
            self.desktop_db.as_deref(),
            filter.include_empty,
            cancelled,
        )
    }
    fn read_session(&self, project_dir: &str, session_id: &str) -> Result<SessionDetail, String> {
        load_session(
            &self.root,
            self.desktop_db.as_deref(),
            project_dir,
            session_id,
        )
    }
    fn search_events(&self, meta: &super::SessionMeta) -> Result<Vec<serde_json::Value>, String> {
        claude_family::search_events(&self.projects_dir(), &meta.project_dir, meta, OPTS)
    }
    fn empty_session_cleanup(&self) -> Option<&dyn EmptySessionCleanup> {
        Some(self)
    }
    fn delete_sessions(
        &self,
        sessions: &[super::search::SessionRef],
        preserve: &mut dyn PreserveUsage,
        outcome: &mut Outcome<'_>,
    ) -> Result<(), String> {
        let base = self.projects_dir();
        super::deletion::trash(sessions, |session| {
            claude_family::trash_plan(&base, &session.project_dir, &session.session_id, OPTS)
        }, preserve, outcome)
    }
    fn resume_command(&self, session_id: &str, fork: bool) -> Option<String> {
        let cli = self.cli()?;
        let (resume, can_fork) = cli::resume_capabilities(&cli);
        if !resume || (fork && !can_fork) { return None }
        Some(format!(
            "{} --resume {}{}",
            shell_quote(&cli.to_string_lossy()),
            shell_quote(session_id),
            if fork { " --fork-session" } else { "" }
        ))
    }
    fn config_spec(&self) -> Vec<ConfigFile> {
        let dir = &self.root;
        vec![
            ConfigFile {
                key: "settings.json".into(),
                label: "settings.json".into(),
                path: dir.join("settings.json"),
            },
            ConfigFile {
                key: "mcp.json".into(),
                label: "mcp.json".into(),
                path: dir.join("mcp.json"),
            },
            ConfigFile {
                key: ".models/default".into(),
                label: ".models/default（默认模型）".into(),
                path: dir.join(".models").join("default"),
            },
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_project_and_id_are_isolated_by_edition() {
        use crate::agents::{deletion::Unchanged, search};
        use std::fs;

        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("Application Support");
        let [international, cn] = editions_in(dir.path(), Some(&config));
        let session = search::SessionRef { project_dir: "same-project".into(), session_id: "aaaa".into() };
        assert!(cn.catalog(false).unwrap().warnings.is_empty());
        for (source, title) in [(&cn, "CN title"), (&international, "International title")] {
            let project = source.projects_dir().join(&session.project_dir);
            fs::create_dir_all(&project).unwrap();
            let message = serde_json::json!({"type":"user", "sessionId":"aaaa", "entrypoint":"cli",
                "message":{"content":format!("Transcript for {title}")}});
            fs::write(project.join("aaaa.jsonl"), message.to_string()).unwrap();
            let db = source.desktop_db.as_ref().unwrap();
            fs::create_dir_all(db.parent().unwrap()).unwrap();
            let writer = rusqlite::Connection::open(db).unwrap();
            writer.execute_batch("CREATE TABLE chat_sessions(session_id TEXT, title TEXT)").unwrap();
            writer.execute("INSERT INTO chat_sessions VALUES ('aaaa', ?1)", [title]).unwrap();
            let catalog = source.catalog(false).unwrap();
            assert_eq!(catalog.sessions.len(), 1);
            assert_eq!(catalog.sessions[0].title.as_deref(), Some(title));
            search::register(source, &catalog);
            assert!(source.config_spec().iter().all(|file| file.path.starts_with(&source.root)));
            assert!(source.watch_locations().iter().any(|(path, spec)| path == db.parent().unwrap() && spec.root_files.contains(&"main.sqlite-wal")));
        }
        for (source, own, other) in [(&cn, "CN title", "International title"), (&international, "International title", "CN title")] {
            let detail = source.read_session(&session.project_dir, &session.session_id).unwrap();
            assert_eq!(detail.meta.title.as_deref(), Some(own));
            let targets = std::slice::from_ref(&session);
            assert_eq!(search::search(source, targets, own, search::next_generation()).unwrap().hits.len(), 1);
            assert!(search::search(source, targets, other, search::next_generation()).unwrap().hits.is_empty());
        }
        // 在操作系统废纸篓之前拦截实际删除清单，测试仅移动临时夹具内的文件。
        struct Capture(Vec<PathBuf>);
        impl PreserveUsage for Capture {
            fn save(&mut self, targets: &[PathBuf]) -> Result<Unchanged, String> {
                self.0.extend_from_slice(targets);
                Err("Captured fixture targets".into())
            }
        }
        let mut capture = Capture(Vec::new());
        let targets = std::slice::from_ref(&session);
        let mut outcome = Outcome::new(targets, &|_| {});
        cn.delete_sessions(targets, &mut capture, &mut outcome).unwrap();
        assert_eq!(capture.0, [cn.projects_dir().join("same-project/aaaa.jsonl").canonicalize().unwrap()]);
        fs::rename(&capture.0[0], dir.path().join("trashed-fixture")).unwrap();
        assert!(cn.catalog(false).unwrap().sessions.is_empty());
        assert_eq!(international.catalog(false).unwrap().sessions.len(), 1);
    }

    #[test]
    fn cn_launcher_only_advertises_available_resume_modes() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let launcher = dir.path().join("qoderclicn");
        for (help, status, expected) in [
            ("--resume ID --fork-session", 0, (true, true)),
            ("-r, --resume=ID", 0, (true, false)),
            ("--resume-mode", 0, (false, false)),
            ("CLI is not installed", 127, (false, false)),
        ] {
            std::fs::write(&launcher, format!("#!/bin/sh\necho '{help}'\nexit {status}\n")).unwrap();
            std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(cli::resume_capabilities(&launcher), expected);
        }
    }

    #[test]
    fn config_spec_lists_three_files_under_qoder_dir() {
        // settings.json / mcp.json / .models/default 均落在 ~/.qoder 下
        let [international, _] = editions();
        let spec = international.config_spec();
        let keys: Vec<&str> = spec.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, ["settings.json", "mcp.json", ".models/default"]);
        let dir = international.root;
        assert_eq!(spec[0].path, dir.join("settings.json"));
        assert_eq!(spec[1].path, dir.join("mcp.json"));
        assert_eq!(spec[2].path, dir.join(".models").join("default"));
    }

    #[test]
    fn desktop_title_replaces_last_prompt_in_catalog_and_detail_without_changing_source_identity() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("projects/source-project");
        std::fs::create_dir_all(&project).unwrap();
        let path = project.join("aaaa.jsonl");
        let transcript = concat!(
            "{\"type\":\"user\",\"sessionId\":\"aaaa\",\"cwd\":\"/work/project\",\"message\":{\"content\":\"Initial task\"}}\n",
            "{\"type\":\"runtime-config\",\"model\":\"mode-original\"}\n",
            "{\"type\":\"last-prompt\",\"lastPrompt\":\"Continue\"}\n");
        std::fs::write(&path, transcript).unwrap();
        let db = dir.path().join("desktop.sqlite");
        let writer = rusqlite::Connection::open(&db).unwrap();
        writer.execute_batch("CREATE TABLE chat_sessions(session_id TEXT PRIMARY KEY,title TEXT,deleted_at INTEGER); INSERT INTO chat_sessions VALUES('aaaa','Named desktop session',NULL)").unwrap();
        let before = std::fs::read(&db).unwrap();
        let catalog = load_catalog(dir.path(), Some(&db), false, &|| false).unwrap();
        let meta = &catalog.sessions[0];
        assert_eq!(meta.title.as_deref(), Some("Named desktop session"));
        assert_eq!(meta.session_id, "aaaa");
        assert_eq!(meta.project_dir, "source-project");
        assert_eq!(meta.cwd.as_deref(), Some("/work/project"));
        assert_eq!(meta.model.as_deref(), Some("mode-original"));
        assert_eq!(meta.source_files, vec![path.clone()]);
        let detail = load_session(dir.path(), Some(&db), "source-project", "aaaa").unwrap();
        assert_eq!(detail.meta.title, meta.title);
        assert_eq!(std::fs::read(&db).unwrap(), before);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), transcript);
    }

    #[test]
    fn catalog_and_detail_keep_each_sessions_recorded_model() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("projects/-tmp-demo");
        std::fs::create_dir_all(&project).unwrap();
        let cases = [("aaaa", "mode-first"), ("bbbb", "mode-second")];
        for (session, model) in cases {
            std::fs::write(project.join(format!("{session}.jsonl")), format!(
                "{{\"type\":\"user\",\"entrypoint\":\"cli\",\"message\":{{\"content\":\"hello\"}}}}\n{{\"type\":\"assistant\",\"message\":{{\"model\":\"{model}\",\"content\":\"answer\"}}}}\n"
            )).unwrap();
        }
        let catalog = load_catalog(dir.path(), None, false, &|| false).unwrap();
        assert_eq!(catalog.sessions.len(), cases.len());
        for (id, model) in cases {
            let meta = catalog.sessions.iter().find(|s| s.session_id == id).unwrap();
            let detail = load_session(dir.path(), None, "-tmp-demo", id).unwrap();
            assert_eq!(meta.model.as_deref(), Some(model));
            assert_eq!(detail.meta.model, meta.model);
        }
    }
}
