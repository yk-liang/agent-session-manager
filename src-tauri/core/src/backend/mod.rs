//! 与传输和 UI 框架无关的后端状态与方法表，桌面应用和 asm-remote 共用。
pub mod protocol;

use crate::agents::deletion::{
    EmptySessionPreview, EmptySessionTarget, Outcome, PreserveUsage, SessionDeletion,
};
use crate::agents::profiles::{self, workspace};
use crate::agents::search::{self, SessionRef};
use crate::agents::{self, CatalogFilter};
use crate::session_catalog::SessionCatalogs;
use crate::session_watch::SessionWatcher;
use crate::usage;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub type EventSink = Arc<dyn Fn(&str, Value) + Send + Sync>;

pub struct Backend {
    catalogs: SessionCatalogs,
    watcher: SessionWatcher,
    collector: usage::collector::InProcess,
    summary_generation: AtomicU64,
    event_generation: AtomicU64,
    emit: EventSink,
}

impl Backend {
    pub fn new(emit: EventSink) -> Self {
        let collector_emit = Arc::clone(&emit);
        let collector = usage::collector::InProcess::start(move |status| {
            collector_emit("usage-sync-status", json!(status));
        });
        search::start_warming();
        Self {
            catalogs: SessionCatalogs::default(),
            watcher: SessionWatcher::default(),
            collector,
            summary_generation: AtomicU64::new(0),
            event_generation: AtomicU64::new(0),
            emit,
        }
    }

    pub fn set_foreground(&self, foreground: bool) {
        self.watcher.set_foreground(foreground);
    }

    pub fn stop(&self) {
        search::stop_warming();
        self.collector.stop();
    }

    /// 只等待会写入账本的采集线程；预热只读日志，可随进程结束。
    pub fn stop_and_wait(&self, timeout: std::time::Duration) -> bool {
        search::stop_warming();
        self.collector.stop_and_wait(timeout)
    }

    pub fn handle(
        &self,
        method: &str,
        params: Value,
        progress: &dyn Fn(Value),
    ) -> Result<Value, String> {
        let p = Params(params);
        // 界面正在等待这些读取大量日志的请求，后台预热让出磁盘和 CPU。
        let _foreground = matches!(
            method,
            "catalog" | "refine_catalog" | "count_sessions" | "search_conversations" | "read_session"
        )
        .then(search::foreground);
        match method {
            "list_agents" => to_value(agents::list_agents()),
            "count_sessions" => to_value(count_sessions(
                &p.agent()?,
                p.flag("includeEmpty")?,
                p.flag("includeArchived")?,
                p.flag("groupEditions")?,
            )?),
            "catalog" => {
                let sources = agents::session_sources(&p.agent()?, p.flag("groupEditions")?)?;
                to_value(self.catalogs.load(
                    sources,
                    p.catalog_filter()?,
                    p.get("generation")?,
                    p.get("revision")?,
                )?)
            }
            "cancel_catalog" => to_value(self.catalogs.cancel(p.get("generation")?)),
            "refine_catalog" => to_value(self.catalogs.refine(
                agents::find_source(&p.agent()?)?.as_ref(),
                p.catalog_filter()?,
                p.get("generation")?,
                p.get("revision")?,
            )?),
            "read_tool_payload" => agents::read_tool_payload(&p.text("token")?),
            "watch_sessions" => {
                let emit = Arc::clone(&self.emit);
                to_value(self.watcher.select(p.get("agent")?, p.get("generation")?, move |signal| {
                    emit("session-files-changed", json!(signal));
                })?)
            }
            "set_foreground" => to_value(self.set_foreground(p.get("foreground")?)),
            "search_conversations" => to_value(search::search(
                agents::find_source(&p.agent()?)?.as_ref(),
                &p.get::<Vec<SessionRef>>("targets")?,
                &p.text("query")?,
                p.get("generation")?,
                &|hits| progress(json!(hits)),
            )?),
            "cancel_conversation_search" => to_value(search::cancel(p.get("generation")?)),
            "read_session" => {
                let source = agents::find_source(&p.agent()?)?;
                let (project_dir, session_id) = (p.text("projectDir")?, p.text("sessionId")?);
                to_value(if p.flag("view")? {
                    source.read_session_view(&project_dir, &session_id)?
                } else {
                    source.read_session(&project_dir, &session_id)?
                })
            }
            "delete_sessions" => {
                let sessions: Vec<SessionRef> = p.get("sessions")?;
                to_value(apply_session_deletion(&p.agent()?, &sessions, progress, |source, usage, outcome| {
                    source.delete_sessions(&sessions, usage, outcome)
                }))
            }
            "preview_empty_sessions" => to_value(preview_empty_sessions(&p.agent()?)?),
            "delete_empty_sessions" => {
                let targets: Vec<EmptySessionTarget> = p.get("targets")?;
                let sessions: Vec<_> = targets.iter().map(|target| target.session.clone()).collect();
                to_value(apply_session_deletion(&p.agent()?, &sessions, progress, |source, usage, outcome| {
                    source
                        .empty_session_cleanup()
                        .ok_or("该 Agent 暂不支持清理空会话")?
                        .delete(&targets, usage, outcome)
                }))
            }
            "set_session_archived" => to_value(set_session_archived(
                &p.agent()?,
                p.text("projectDir")?,
                p.text("sessionId")?,
                p.get("archived")?,
            )?),
            "resume_command" => {
                let (session_id, fork) = (p.text("sessionId")?, p.flag("fork")?);
                to_value(
                    agents::find_source(&p.agent()?)
                        .ok()
                        .and_then(|source| source.resume_command(&session_id, fork)),
                )
            }
            "usage_sync_status" => to_value(self.collector.status()),
            "check_usage_now" => to_value(self.collector.check_now()),
            "recollect_usage" => to_value(self.collector.recollect(p.agent()?)?),
            "read_usage_summary" => {
                let generation = p.get("generation")?;
                self.summary_generation.fetch_max(generation, Ordering::SeqCst);
                to_value(usage::summary::read(p.get("query")?, &|| {
                    self.summary_generation.load(Ordering::SeqCst) != generation
                })?)
            }
            "cancel_usage_summary" => {
                self.summary_generation.fetch_max(p.get("generation")?, Ordering::SeqCst);
                Ok(Value::Null)
            }
            "read_request_events" => {
                let generation = p.get("generation")?;
                self.event_generation.fetch_max(generation, Ordering::SeqCst);
                to_value(usage::events::read(p.get("query")?, &|| {
                    self.event_generation.load(Ordering::SeqCst) != generation
                })?)
            }
            "cancel_request_events" => {
                self.event_generation.fetch_max(p.get("generation")?, Ordering::SeqCst);
                Ok(Value::Null)
            }
            "clear_orphan_requests" => {
                let removed = usage::events::clear_orphans(p.get("query")?)?;
                if removed > 0 {
                    self.collector.ledger_changed();
                }
                to_value(removed)
            }
            "get_model_prices" => to_value(usage::pricing::list_model_prices(
                p.get::<Option<String>>("agent")?.as_deref(),
            )?),
            "sync_pricing" => {
                let status = usage::pricing::apply_sync_payload(p.get("payload")?)?;
                (self.emit)("usage-pricing-updated", json!(status.revision));
                to_value(status)
            }
            "get_current_config" => to_value(profiles::get_current_config(&p.agent()?)?),
            "list_profiles" => to_value(profiles::list_profiles(&p.agent()?)?),
            "save_profile" => to_value(profiles::save_profile(
                &p.agent()?,
                p.text("name")?,
                &p.text("expectedRevision")?,
            )?),
            "delete_profile" => to_value(profiles::delete_profile(&p.agent()?, p.text("name")?)?),
            "update_config_file" => to_value(workspace::update_file(
                &p.agent()?,
                &p.text("key")?,
                &p.text("content")?,
                &p.text("expectedRevision")?,
            )?),
            "get_config_workspace" => to_value(workspace::get_workspace(&p.agent()?)?),
            "validate_config_content" => to_value(workspace::validate_content(
                &p.agent()?,
                &p.text("key")?,
                &p.text("content")?,
            )?),
            "preview_config_change" => to_value(workspace::preview_change(
                &p.agent()?,
                p.get("kind")?,
                &p.text("target")?,
            )?),
            "apply_config_change" => to_value(workspace::apply_change(
                &p.agent()?,
                p.get("kind")?,
                &p.text("target")?,
                &p.text("expectedCurrent")?,
                &p.text("expectedTarget")?,
            )?),
            _ => Err(format!("未知方法：{method}")),
        }
    }
}

/// 请求参数是以 camelCase 字段名为键的 JSON 对象。
struct Params(Value);

impl Params {
    fn get<T: DeserializeOwned>(&self, key: &str) -> Result<T, String> {
        T::deserialize(&self.0[key]).map_err(|error| format!("请求参数 {key} 无效：{error}"))
    }

    fn text(&self, key: &str) -> Result<String, String> {
        self.get(key)
    }

    fn flag(&self, key: &str) -> Result<bool, String> {
        Ok(self.get::<Option<bool>>(key)?.unwrap_or(false))
    }

    fn agent(&self) -> Result<String, String> {
        self.text("agent")
    }

    fn catalog_filter(&self) -> Result<CatalogFilter, String> {
        Ok(CatalogFilter {
            include_empty: self.flag("includeEmpty")?,
            include_archived: self.flag("includeArchived")?,
        })
    }
}

fn to_value<T: Serialize>(value: T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| format!("无法序列化返回结果：{error}"))
}

fn count_sessions(
    agent: &str,
    include_empty: bool,
    include_archived: bool,
    group_editions: bool,
) -> Result<Option<usize>, String> {
    let mut count = 0;
    for source in agents::session_sources(agent, group_editions)? {
        let filter = CatalogFilter {
            include_empty,
            include_archived: include_archived && source.supports_archived_sessions(),
        };
        let catalog = source.scan_catalog(filter, &|| false)?;
        if !catalog.warnings.is_empty() {
            return Ok(None);
        }
        count += catalog.sessions.len();
    }
    Ok(Some(count))
}

fn apply_session_deletion(
    agent: &str,
    sessions: &[SessionRef],
    progress: &dyn Fn(Value),
    delete: impl FnOnce(
        &dyn agents::AgentSource,
        &mut dyn PreserveUsage,
        &mut Outcome<'_>,
    ) -> Result<(), String>,
) -> SessionDeletion {
    let report = |settled: usize| progress(json!(settled));
    let mut outcome = Outcome::new(sessions, &report);
    let result = agents::find_source(agent).and_then(|source| {
        let mut usage = usage::preserve_for_deletion(agent)?;
        delete(source.as_ref(), &mut usage, &mut outcome)
    });
    if let Err(error) = result {
        outcome.fail_rest(&error);
    }
    outcome.finish()
}

#[derive(Default, Serialize)]
struct EmptySessionPreviews {
    grouped: bool,
    sources: BTreeMap<&'static str, EmptySessionPreview>,
    warnings: Vec<String>,
}

fn preview_empty_sessions(agent: &str) -> Result<EmptySessionPreviews, String> {
    let sources = agents::session_sources(agent, true)?;
    let mut previews = EmptySessionPreviews {
        grouped: sources.len() > 1,
        ..Default::default()
    };
    let mut supported = false;
    for source in sources {
        let Some(cleanup) = source.empty_session_cleanup() else {
            continue;
        };
        supported = true;
        match cleanup.preview() {
            Ok(preview) => {
                previews.sources.insert(source.id(), preview);
            }
            Err(error) => previews
                .warnings
                .push(format!("{}：{error}", source.display_name())),
        }
    }
    if !supported {
        return Err("该 Agent 暂不支持清理空会话".into());
    }
    Ok(previews)
}

#[derive(Serialize)]
struct ArchiveOutcome {
    changed: Vec<agents::ArchiveChange>,
    error: Option<String>,
}

fn set_session_archived(
    agent: &str,
    project_dir: String,
    session_id: String,
    archived: bool,
) -> Result<ArchiveOutcome, String> {
    let source = agents::find_source(agent)?;
    if agent == "codex" {
        let before = agents::codex::archive_snapshot()?
            .into_iter()
            .map(|change| (change.session, change.archived))
            .collect::<HashMap<_, _>>();
        let result = source.set_session_archived(&project_dir, &session_id, archived);
        let changed = agents::codex::archive_snapshot()?
            .into_iter()
            .filter(|change| before.get(&change.session) == Some(&!change.archived))
            .collect();
        return Ok(ArchiveOutcome {
            changed,
            error: result.err(),
        });
    }
    source.set_session_archived(&project_dir, &session_id, archived)?;
    Ok(ArchiveOutcome {
        changed: vec![agents::ArchiveChange {
            session: SessionRef {
                project_dir,
                session_id,
            },
            archived,
        }],
        error: None,
    })
}
