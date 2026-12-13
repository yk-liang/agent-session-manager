use crate::agents::{self, check_catalog_cancelled, AgentSource, Catalog, CatalogFilter, CatalogRefinement};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::ErrorKind;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

type Scope = (&'static str, CatalogFilter);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    revision: u64,
    #[serde(flatten)]
    catalog: Catalog,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    missing_project_paths: Vec<String>,
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum CatalogView {
    Single(Snapshot),
    Sources { revision: u64, sources: BTreeMap<&'static str, Snapshot> },
}

struct State {
    revision: u64,
    snapshots: HashMap<Scope, Snapshot>,
    registered: HashMap<&'static str, u64>,
    refinement: Option<(u64, Scope, CatalogRefinement)>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            // 从进程启动时刻起算：远端助手重启后，前端缓存的旧 revision 不会被误判为未变化。
            revision: chrono::Utc::now().timestamp_millis() as u64,
            snapshots: HashMap::new(),
            registered: HashMap::new(),
            refinement: None,
        }
    }
}

#[derive(Default)]
pub struct SessionCatalogs {
    generation: AtomicU64,
    state: Mutex<State>,
}

impl SessionCatalogs {
    pub fn cancel(&self, generation: u64) {
        self.generation.fetch_max(generation, Ordering::SeqCst);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state
            .refinement
            .as_ref()
            .is_some_and(|(pending, _, _)| *pending < generation)
        {
            state.refinement = None;
        }
    }

    pub fn load(
        &self,
        sources: Vec<Box<dyn AgentSource>>,
        filter: CatalogFilter,
        generation: u64,
        revision: Option<u64>,
    ) -> Result<Option<CatalogView>, String> {
        self.cancel(generation);
        let cancelled = || self.generation.load(Ordering::SeqCst) != generation;
        let mut prepared = Vec::new();
        for source in sources {
            let (catalog, refine) = source.prepare_catalog(filter, &cancelled)?;
            let missing = missing_project_paths(&catalog, &cancelled)?;
            prepared.push((source, catalog, refine, missing));
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        check_catalog_cancelled(&cancelled)?;
        state.refinement = None;
        let mut scopes = Vec::new();
        let mut latest = 0;
        for (source, catalog, refine, missing) in prepared {
            let scope = (source.id(), filter);
            if let Some(refine) = refine {
                state.refinement = Some((generation, scope, refine));
            }
            latest = latest.max(state.publish(source.as_ref(), scope, catalog, missing));
            scopes.push(scope);
        }
        // 单调递增的全局 revision 可直接表示整组；正文搜索索引仍按物理来源登记。
        if revision == Some(latest) { return Ok(None) }
        if let [scope] = scopes.as_slice() {
            return Ok(Some(CatalogView::Single(state.snapshots[scope].clone())));
        }
        let sources = scopes.into_iter().map(|scope| (scope.0, state.snapshots[&scope].clone())).collect();
        Ok(Some(CatalogView::Sources { revision: latest, sources }))
    }

    pub fn refine(
        &self,
        source: &dyn AgentSource,
        filter: CatalogFilter,
        generation: u64,
        revision: Option<u64>,
    ) -> Result<Option<Snapshot>, String> {
        let cancelled = || self.generation.load(Ordering::SeqCst) != generation;
        let scope = (source.id(), filter);
        let refine = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            check_catalog_cancelled(&cancelled)?;
            let Some((_, _, refine)) = state
                .refinement
                .take_if(|(pending, target, _)| *pending == generation && *target == scope)
            else {
                return Ok(None);
            };
            refine
        };
        let catalog = refine(&cancelled)?;
        let missing_paths = missing_project_paths(&catalog, &cancelled)?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        check_catalog_cancelled(&cancelled)?;
        let latest = state.publish(source, scope, catalog, missing_paths);
        Ok((revision != Some(latest)).then(|| state.snapshots[&scope].clone()))
    }
}

fn missing_project_paths(
    catalog: &Catalog,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<String>, String> {
    // 目录可能在会话日志无变化时被移动或恢复。
    let paths: BTreeSet<_> = catalog
        .projects
        .iter()
        .map(|project| project.display_path.as_str())
        .chain(catalog.session_group_hints.iter().filter_map(|hint| hint.root.as_deref()))
        .chain(catalog.sessions.iter().filter_map(|session| session.subagent.as_ref()?.project_owner.as_ref()?.cwd.as_deref()))
        .collect();
    let mut missing = Vec::new();
    for path in paths {
        check_catalog_cancelled(cancelled)?;
        let directory = Path::new(path);
        if !directory.is_absolute() {
            continue;
        }
        let is_missing = match directory.metadata() {
            Ok(metadata) => !metadata.is_dir(),
            Err(error) => matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory),
        };
        if is_missing {
            missing.push(path.to_owned());
        }
    }
    Ok(missing)
}

impl State {
    fn publish(
        &mut self,
        source: &dyn AgentSource,
        scope: Scope,
        catalog: Catalog,
        missing_project_paths: Vec<String>,
    ) -> u64 {
        let snapshot = match self.snapshots.entry(scope) {
            std::collections::hash_map::Entry::Occupied(entry)
                if entry.get().catalog == catalog && entry.get().missing_project_paths == missing_project_paths =>
            {
                entry.into_mut()
            }
            entry => {
                self.revision += 1;
                entry
                    .insert_entry(Snapshot {
                        revision: self.revision,
                        catalog,
                        missing_project_paths,
                    })
                    .into_mut()
            }
        };
        let revision = snapshot.revision;
        if self.registered.get(&scope.0) != Some(&revision) {
            agents::search::register(source, &snapshot.catalog);
            self.registered.insert(scope.0, revision);
        }
        revision
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::{Project, SessionGroupHint};
    use std::fs;

    #[test]
    fn grouped_revision_changes_when_either_edition_gains_or_loses_a_session() {
        let home = tempfile::tempdir().unwrap();
        let state = SessionCatalogs::default();
        let load = |revision| {
            let editions = agents::qoder::editions_in(home.path(), None);
            let sources = editions.into_iter().map(|edition| Box::new(edition) as Box<dyn AgentSource>).collect();
            match state.load(sources, CatalogFilter::default(), 1, revision).unwrap()? {
                CatalogView::Sources { revision, sources } => Some((revision, sources)),
                _ => panic!("Expected an edition-scoped catalog"),
            }
        };
        let write = |folder: &str| {
            let project = home.path().join(folder).join("projects/project");
            fs::create_dir_all(&project).unwrap();
            let log = project.join("aaaa.jsonl");
            fs::write(&log, r#"{"type":"user","entrypoint":"cli","message":{"content":"hello"}}"#).unwrap();
            log
        };
        let cn = write(".qoder-cn");
        let (first, only_cn) = load(None).unwrap();
        assert!(only_cn["qoder"].catalog.sessions.is_empty());
        assert!(only_cn["qoder"].catalog.warnings.is_empty());
        assert_eq!(only_cn["qoder-cn"].catalog.sessions.len(), 1);
        assert!(load(Some(first)).is_none());
        write(".qoder");
        let (second, both) = load(Some(first)).unwrap();
        assert!(second > first);
        assert!(both.values().all(|s| s.catalog.sessions.len() == 1));
        fs::remove_file(cn).unwrap();
        let (_, only_intl) = load(Some(second)).unwrap();
        assert_eq!(only_intl["qoder"].catalog.sessions.len(), 1);
        assert!(only_intl["qoder-cn"].catalog.sessions.is_empty());
    }

    #[test]
    fn detects_missing_groups_and_rechecks_symlink_targets() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let root = temp.path().join("group");
        let alias = temp.path().join("alias");
        std::os::unix::fs::symlink(&project, &alias).unwrap();
        fs::create_dir(&root).unwrap();
        let mut catalog = agents::assemble_catalog(Vec::new());
        for path in [project.as_path(), alias.as_path(), Path::new("unknown-project")] {
            catalog.projects.push(Project {
                dir_name: path.display().to_string(),
                display_path: path.display().to_string(),
                session_count: 1,
                last_activity: None,
            });
        }
        catalog.session_group_hints.push(SessionGroupHint {
            project_dir: "source".into(),
            session_id: "session".into(),
            root: Some(root.display().to_string()),
        });
        assert_eq!(
            missing_project_paths(&catalog, &|| false).unwrap(),
            [alias.display().to_string(), project.display().to_string()]
        );

        fs::create_dir(&project).unwrap();
        fs::remove_dir(&root).unwrap();
        fs::write(&root, "a file is no longer a project directory").unwrap();
        assert_eq!(
            missing_project_paths(&catalog, &|| false).unwrap(),
            [root.display().to_string()]
        );
    }
}
