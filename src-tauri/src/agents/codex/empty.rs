//! Destructive cleanup requires stronger evidence than the catalog's display statistics.
mod state;

use super::{catalog, codex_home, deletion, escape_cwd, history, storage, CodexSource};
use crate::agents::{
    deletion::{
        EmptySessionCleanup, EmptySessionPreview, EmptySessionPreviewTarget, EmptySessionTarget,
        Outcome, PreserveUsage,
    },
    search::SessionRef,
    CatalogFilter,
};
use serde::{de::IgnoredAny, Deserialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, Metadata};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const MIN_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_INIT_BYTES: u64 = 256 * 1024;
pub(super) const NO_LONGER_EMPTY: &str = "无法确认 Codex 会话仍为空，已保留";

struct Verified {
    target: EmptySessionTarget,
    path: PathBuf,
    modified_at: Option<String>,
}

impl EmptySessionCleanup for CodexSource {
    fn preview(&self) -> Result<EmptySessionPreview, String> {
        preview(&codex_home())
    }

    fn delete(
        &self,
        targets: &[EmptySessionTarget],
        preserve: &mut dyn PreserveUsage,
        outcome: &mut Outcome<'_>,
    ) -> Result<(), String> {
        deletion::delete_empty(&codex_home(), targets, preserve, outcome)
    }
}

pub(super) fn preview(home: &Path) -> Result<EmptySessionPreview, String> {
    let root = home.join("sessions");
    // 归组仍用完整目录。清理无需统计每个会话的正文，只读自身满足范围条件的候选日志。
    let mut catalog = catalog::Scan::new(
        &root,
        CatalogFilter {
            include_empty: true,
            ..Default::default()
        },
        &|| false,
    )?
    .read(true, &|| false)?;
    let index = deletion::Index::scan(&root)?;
    let cutoff = cutoff()?;
    let mut verified = Vec::new();
    for meta in &catalog.sessions {
        if !meta.stats_pending && !meta.is_empty() {
            continue;
        }
        let session = SessionRef::from(meta);
        let Some(path) = index.empty_rollout(&session) else {
            continue;
        };
        match file_evidence(path, &session, cutoff) {
            Ok(Some(proof)) => verified.push(proof),
            Ok(None) => {}
            Err(error) => catalog.warnings.push(error),
        }
    }
    let initialized: HashSet<_> = verified
        .iter()
        .map(|proof| proof.target.session.clone())
        .collect();
    catalog.sessions.retain(|meta| {
        initialized.contains(&SessionRef::from(meta)) || (!meta.stats_pending && meta.is_empty())
    });
    let targets = match state::retain_verified(home, cutoff, &mut verified) {
        Ok(()) => verified
            .into_iter()
            .map(|proof| EmptySessionPreviewTarget {
                target: proof.target,
                reason: "仅有初始化记录，未开始对话",
                modified_at: proof.modified_at,
            })
            .collect(),
        Err(error) => {
            catalog.warnings.push(error);
            Vec::new()
        }
    };
    Ok(EmptySessionPreview { catalog, targets })
}

pub(super) fn recheck(home: &Path, path: &Path, target: &EmptySessionTarget) -> Result<(), String> {
    let cutoff = cutoff()?;
    let proof = file_evidence(path, &target.session, cutoff)?.ok_or(NO_LONGER_EMPTY)?;
    if proof.target.revision != target.revision {
        return Err("Codex 会话在预览后已变化，请重新扫描后再清理".into());
    }
    let mut verified = vec![proof];
    state::retain_verified(home, cutoff, &mut verified)?;
    if verified.is_empty() {
        return Err(NO_LONGER_EMPTY.into());
    }
    // 索引核对可能耗时，紧邻删除前再读一次完整文件，防止这期间追加了对话。
    if file_evidence(path, &target.session, cutoff)?
        .is_none_or(|p| p.target.revision != target.revision)
    {
        return Err(NO_LONGER_EMPTY.into());
    }
    Ok(())
}

fn cutoff() -> Result<SystemTime, String> {
    SystemTime::now()
        .checked_sub(MIN_AGE)
        .ok_or_else(|| "无法确认 Codex 会话最后修改时间".into())
}

fn file_evidence(
    path: &Path,
    session: &SessionRef,
    cutoff: SystemTime,
) -> Result<Option<Verified>, String> {
    let error = |err| format!("无法核对 Codex 空会话日志 {path:?}：{err}");
    let meta = fs::symlink_metadata(path).map_err(error)?;
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.len() == 0
        || meta.len() > MAX_INIT_BYTES
        || meta.modified().map_err(error)? > cutoff
        || history::filename_id(path) != Some(session.session_id.as_str())
    {
        return Ok(None);
    }
    let reader = storage::Reader::open(path).map_err(error)?;
    let stamp = version(&meta);
    if version(reader.metadata()) != stamp {
        return Ok(None);
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    reader
        .take(MAX_INIT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(error)?;
    if bytes.len() as u64 > MAX_INIT_BYTES || !initialization_only(&bytes, session) {
        return Ok(None);
    }
    let after = fs::symlink_metadata(path).map_err(error)?;
    if !after.is_file() || version(&after) != stamp {
        return Ok(None);
    }
    let mut hash = Sha256::new();
    hash.update(path.as_os_str().as_encoded_bytes());
    for value in stamp {
        hash.update(value.to_le_bytes());
    }
    hash.update(bytes);
    Ok(Some(Verified {
        path: path.to_owned(),
        target: EmptySessionTarget {
            session: session.clone(),
            revision: format!("codex-init:{:x}", hash.finalize()),
        },
        modified_at: crate::agents::ms_to_iso(meta.mtime().saturating_mul(1000)),
    }))
}

fn version(meta: &Metadata) -> [u64; 8] {
    [
        meta.dev(),
        meta.ino(),
        meta.nlink(),
        meta.len(),
        meta.mtime() as u64,
        meta.mtime_nsec() as u64,
        meta.ctime() as u64,
        meta.ctime_nsec() as u64,
    ]
}

fn initialization_only(bytes: &[u8], session: &SessionRef) -> bool {
    // 只承认一条完整的已知初始化记录。额外记录即使不显示在列表里，也可能是对话证据。
    if !bytes.ends_with(b"\n") {
        return false;
    }
    let mut lines = bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.iter().all(u8::is_ascii_whitespace));
    let Some(record) = lines
        .next()
        .and_then(|line| serde_json::from_slice::<InitRecord>(line).ok())
    else {
        return false;
    };
    lines.next().is_none()
        && record.ordinal.is_none_or(|ordinal| ordinal == 0)
        && record.payload.matches(session)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InitRecord {
    #[serde(rename = "type")]
    _kind: InitKind,
    #[serde(rename = "timestamp")]
    _timestamp: String,
    ordinal: Option<u64>,
    payload: InitMeta,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum InitKind {
    SessionMeta,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InitMeta {
    id: Option<String>,
    session_id: Option<String>,
    cwd: String,
    source: String,
    thread_source: Option<String>,
    history_mode: Option<String>,
    history_base: Option<IgnoredAny>,
    forked_from_id: Option<IgnoredAny>,
    parent_thread_id: Option<IgnoredAny>,
    attached_to_thread_id: Option<IgnoredAny>,
    attached_thread: Option<bool>,
    #[serde(rename = "timestamp")]
    _timestamp: Option<String>,
    #[serde(rename = "account_scoped")]
    _account_scoped: Option<bool>,
    #[serde(rename = "creator_user_id")]
    _creator_user_id: Option<String>,
    #[serde(rename = "creator_account_id")]
    _creator_account_id: Option<String>,
    #[serde(rename = "runtime_workspace_roots")]
    _runtime_workspace_roots: Option<Vec<String>>,
    #[serde(rename = "originator")]
    _originator: Option<String>,
    #[serde(rename = "cli_version")]
    _cli_version: Option<String>,
    #[serde(rename = "model_provider")]
    _model_provider: Option<String>,
    #[serde(rename = "base_instructions")]
    _base_instructions: Option<IgnoredAny>,
    #[serde(rename = "git")]
    _git: Option<IgnoredAny>,
    #[serde(rename = "context_window")]
    _context_window: Option<IgnoredAny>,
}

impl InitMeta {
    fn matches(&self, session: &SessionRef) -> bool {
        let id = session.session_id.as_str();
        self.id.as_deref().or(self.session_id.as_deref()) == Some(id)
            && self.id.as_deref().is_none_or(|recorded| recorded == id)
            && self
                .session_id
                .as_deref()
                .is_none_or(|recorded| recorded == id)
            && Path::new(&self.cwd).is_absolute()
            && escape_cwd(&self.cwd) == session.project_dir
            && matches!(
                self.source.as_str(),
                "cli" | "vscode" | "mcp" | "appServer" | "exec"
            )
            && matches!(self.thread_source.as_deref(), None | Some("user"))
            && matches!(
                self.history_mode.as_deref(),
                None | Some("legacy" | "paginated")
            )
            && self.history_base.is_none()
            && self.forked_from_id.is_none()
            && self.parent_thread_id.is_none()
            && self.attached_to_thread_id.is_none()
            && !self.attached_thread.unwrap_or(false)
    }
}
