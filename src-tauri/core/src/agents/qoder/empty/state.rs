//! 无正文时，只收录空目录、初始化状态和已知的压缩索引；其余目录原样保留。
use super::{fingerprint, old_enough, read_small_file, stamp, VerifiedEmpty, STATE_REVISION_PREFIX};
use serde::Deserialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::fs::{self, Metadata};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub(super) fn evidence(path: &Path, id: &str, now: SystemTime) -> Result<Option<VerifiedEmpty>, String> {
    let Some(mut proof) = StateProof::new(path, now)? else { return Ok(None) };
    let Some(children) = entries(path, &["state.json", "compression-v2"])? else { return Ok(None) };
    for entry in children {
        if entry.file_name().is_some_and(|name| name == "state.json") {
            if !proof.file(&entry, now, |bytes| session_state_only(bytes, id))? { return Ok(None); }
        } else {
            if !proof.directory(&entry, now)? { return Ok(None); }
            let Some(index) = entries(&entry, &["state.json"])? else { return Ok(None) };
            for file in index {
                if !proof.file(&file, now, compression_index_only)? { return Ok(None); }
            }
        }
    }
    for (entry, before) in &proof.entries {
        if stamp(&metadata(entry)?) != stamp(before) { return Ok(None); }
    }
    Ok(Some(VerifiedEmpty {
        path: path.to_owned(), revision: format!("{STATE_REVISION_PREFIX}{:x}", proof.digest.finalize()),
        reason: "没有对话日志，仅有状态目录", size_bytes: proof.size_bytes, modified_secs: proof.modified_secs,
    }))
}

struct StateProof {
    digest: Sha256,
    entries: Vec<(PathBuf, Metadata)>,
    size_bytes: u64,
    modified_secs: i64,
}

impl StateProof {
    fn new(path: &Path, now: SystemTime) -> Result<Option<Self>, String> {
        let mut proof = Self { digest: Sha256::new(), entries: Vec::new(), size_bytes: 0, modified_secs: i64::MIN };
        Ok(proof.directory(path, now)?.then_some(proof))
    }

    fn record(&mut self, path: &Path, meta: Metadata, bytes: &[u8]) {
        fingerprint(&mut self.digest, path, &meta, bytes);
        self.size_bytes += bytes.len() as u64;
        self.modified_secs = self.modified_secs.max(meta.mtime());
        self.entries.push((path.to_owned(), meta));
    }

    fn directory(&mut self, path: &Path, now: SystemTime) -> Result<bool, String> {
        let meta = metadata(path)?;
        if !meta.is_dir() || !old_enough(&meta, now) { return Ok(false); }
        self.record(path, meta, &[]);
        Ok(true)
    }

    fn file(&mut self, path: &Path, now: SystemTime, valid: impl FnOnce(&[u8]) -> bool) -> Result<bool, String> {
        let Some((meta, bytes)) = read_small_file(path, now)? else { return Ok(false) };
        if !valid(&bytes) { return Ok(false); }
        self.record(path, meta, &bytes);
        Ok(true)
    }
}

fn metadata(path: &Path) -> Result<Metadata, String> {
    fs::symlink_metadata(path).map_err(|err| format!("无法核对 Qoder 会话状态 {path:?}：{err}"))
}

fn entries(path: &Path, allowed: &[&str]) -> Result<Option<Vec<PathBuf>>, String> {
    let error = |err| format!("无法核对 Qoder 会话状态目录 {path:?}：{err}");
    let mut entries = Vec::new();
    for entry in fs::read_dir(path).map_err(error)? {
        let entry = entry.map_err(error)?;
        if !entry.file_name().to_str().is_some_and(|name| allowed.contains(&name)) { return Ok(None); }
        entries.push(entry.path());
    }
    entries.sort_unstable();
    Ok(Some(entries))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SessionState {
    session_id: String,
    #[serde(rename = "revision")]
    _revision: u64,
    created_at: String,
    updated_at: String,
    data: Map<String, Value>,
    items: Map<String, Value>,
    #[serde(default, rename = "workspaceDirectories")]
    _workspace_directories: Vec<String>,
}

fn session_state_only(bytes: &[u8], id: &str) -> bool {
    serde_json::from_slice::<SessionState>(bytes).is_ok_and(|state| {
        state.session_id == id && state.data.is_empty() && state.items.is_empty()
            && [state.created_at, state.updated_at].iter().all(|time| chrono::DateTime::parse_from_rfc3339(time).is_ok())
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompressionIndex {
    version: u64,
    state: CompressionState,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CompressionState {
    replacement_decisions: Map<String, Value>,
    seen_function_response_ids: Vec<String>,
}

fn compression_index_only(bytes: &[u8]) -> bool {
    // 响应 ID 索引不含正文；真正的替换决定或未知版本保留。
    serde_json::from_slice::<CompressionIndex>(bytes).is_ok_and(|index| {
        index.version == 2 && index.state.replacement_decisions.is_empty()
            && index.state.seen_function_response_ids.iter().all(|id| {
                (1..=128).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            })
    })
}
