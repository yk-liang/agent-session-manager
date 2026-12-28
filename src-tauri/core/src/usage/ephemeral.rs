//! 导入不落盘会话的计量队列。各 Agent 的扩展只写入计量，应用退出期间留在队列中等待入账。
use super::{
    cache::FileCache,
    ledger::Ledger,
    parse::{normalize, qualified_model, recorded_fields},
    request_parse::{RequestMeta, RequestOutcome},
    source_error,
    types::{ParserState, Sample, Tokens},
};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{ErrorKind, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

/// 请求来源标记。这类请求没有会话日志，孤儿清理会跳过。
pub(super) const SOURCE: &str = "ephemeral";
const AGENTS: [&str; 4] = ["claude", "codex", "opencode", "pi"];
const FORMAT_VERSION: u8 = 1;
const PARSER_VERSION: u8 = 1;
const BATCH: usize = 512;
const MAX_EVENT_BYTES: u64 = 16 * 1024;
const MAX_TEXT_BYTES: usize = 512;
const DAY_MS: i64 = 86_400_000;
/// Claude 写入日志与扩展记录同一次调用的最大时间差。
const CLAUDE_LOG_WINDOW_MS: u64 = 5_000;

#[derive(Deserialize)]
struct Event {
    v: u8,
    session: String,
    id: String,
    model: String,
    at: i64,
    usage: Value,
    #[serde(default)]
    failed: bool,
    provider: Option<String>,
    #[serde(rename = "nativeSession")]
    native_session: Option<String>,
}

impl Event {
    /// 文件不是完整的计量事件时返回 None，读取失败时返回错误以便重试。
    fn read(path: &Path) -> std::io::Result<Option<Self>> {
        let file =
            fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
        if !file.metadata()?.is_file() {
            return Err(std::io::Error::other("计量事件必须是普通文件"));
        }
        let mut data = Vec::new();
        file.take(MAX_EVENT_BYTES + 1).read_to_end(&mut data)?;
        if data.len() as u64 > MAX_EVENT_BYTES {
            return Ok(None);
        }
        Ok(serde_json::from_slice(&data).ok().filter(Self::valid))
    }

    fn valid(&self) -> bool {
        self.v == FORMAT_VERSION
            && self.at > 0
            && self.at <= chrono::Utc::now().timestamp_millis() + DAY_MS
            && !self.session.trim().is_empty()
            && !self.id.trim().is_empty()
            && [&self.session, &self.id, &self.model]
                .into_iter()
                .chain(&self.provider)
                .all(|value| value.len() <= MAX_TEXT_BYTES)
    }

    fn into_sample(self, agent: &str) -> Option<Sample> {
        let (tokens, partial) = normalize(&self.usage, agent)?;
        let provider = self.provider.filter(|provider| !provider.trim().is_empty());
        let model = Some(self.model.trim()).filter(|model| !model.is_empty());
        let prefix = provider.as_deref().filter(|_| matches!(agent, "pi" | "opencode"));
        let model = qualified_model(prefix, model);
        // 与各 Agent 日志归并后的请求身份一致。
        let key = match agent {
            "codex" => format!("response:{}", self.id),
            "opencode" => self.id.clone(),
            "pi" => format!("{}:entry:{}", self.session, self.id),
            _ => format!("session:{}:ephemeral:{}", self.session, self.id),
        };
        let native_session = self.native_session.filter(|id| {
            agent == "opencode"
                && provider.as_deref() == Some("claude-agent")
                && !id.trim().is_empty()
                && id.len() <= MAX_TEXT_BYTES
        });
        let mut sample = Sample::unmeasured(key, &self.session, model, self.at, 0);
        sample.tokens = tokens;
        sample.partial = partial;
        sample.details = recorded_fields(&self.usage, agent);
        sample.response_id = (agent == "codex").then(|| self.id.clone());
        sample.request = RequestMeta {
            // Claude 的事件 ID 由轮次和序号组成，不是服务端请求 ID。
            request_id: (agent != "claude").then_some(self.id),
            provider,
            native_session,
            source: Some(SOURCE.into()),
            status: self.failed.then_some(RequestOutcome::Failed),
            scope: Some("request".into()),
            ..Default::default()
        };
        Some(sample)
    }
}

pub(super) fn directory(ledger: &Path) -> PathBuf {
    ledger.with_file_name("ephemeral")
}

/// 识别新到达的计量文件。文件入账删除后的通知不会再次触发采集。
pub(super) fn queued_agent<'a>(directory: &Path, path: &'a Path) -> Option<&'a str> {
    let queue = path.parent()?;
    let agent = queue.file_name()?.to_str()?;
    (queue.parent() == Some(directory) && AGENTS.contains(&agent) && is_event(path) && path.is_file())
        .then_some(agent)
}

fn is_event(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "json")
}

/// 将该 Agent 的队列写入账本，由随后的日志同步统一更新索引。调用方须持有账本写锁。
pub(super) fn import(
    ledger: &mut Ledger,
    directory: &Path,
    agent: &str,
    cancel: &dyn Fn() -> bool,
) -> Result<(), String> {
    if !AGENTS.contains(&agent) {
        return Ok(());
    }
    let mut first_error = None;
    loop {
        let paths = pending(directory, agent)?;
        let mut sessions = BTreeMap::<String, (Vec<Sample>, Vec<&Path>)>::new();
        let mut handled = 0;
        let mut settle = |path: &Path, result: std::io::Result<()>| match result {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                first_error.get_or_insert_with(|| source_error(path, error));
            }
            _ => handled += 1,
        };
        for path in &paths {
            if cancel() {
                return Err("采集已停止".into());
            }
            match Event::read(path) {
                Ok(event) => {
                    if let Some(sample) = event.and_then(|event| event.into_sample(agent)) {
                        let (samples, files) = sessions.entry(sample.session.clone()).or_default();
                        samples.push(sample);
                        files.push(path);
                    } else {
                        // 无法识别的文件改名保留，不再重复读取。
                        settle(path, fs::rename(path, path.with_extension("invalid")));
                    }
                }
                Err(error) => settle(path, Err(error)),
            }
        }
        for (session, (samples, files)) in sessions {
            if cancel() {
                return Err("采集已停止".into());
            }
            // 每个会话对应一个固定的逻辑来源，后续批次与重放都归并到同一条账本记录。
            let origin = directory.join(agent).join(format!("{:x}", Sha256::digest(session.as_bytes())));
            let file = FileCache {
                parser_version: PARSER_VERSION,
                state: ParserState { session, ..Default::default() },
                samples,
                ..Default::default()
            };
            ledger.record(agent, &origin, &file, chrono::Utc::now().timestamp_millis(), false)?;
            for path in files {
                settle(path, fs::remove_file(path));
            }
        }
        if paths.len() < BATCH || handled == 0 {
            break;
        }
    }
    first_error.map_or(Ok(()), Err)
}

fn pending(directory: &Path, agent: &str) -> Result<Vec<PathBuf>, String> {
    let queue = directory.join(agent);
    for path in [directory, &queue] {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(source_error(path, "计量队列必须是普通目录")),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(source_error(path, error)),
        }
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(&queue).map_err(|error| source_error(&queue, error))? {
        let entry = entry.map_err(|error| source_error(&queue, error))?;
        let path = entry.path();
        if is_event(&path) && entry.file_type().is_ok_and(|kind| kind.is_file()) {
            paths.push(path);
            if paths.len() == BATCH {
                break;
            }
        }
    }
    Ok(paths)
}

/// 取出队列来源的计量，其余来源按会话日志的规则归并。
pub(super) fn take_samples(files: &mut BTreeMap<PathBuf, FileCache>) -> Vec<Sample> {
    let mut samples = Vec::new();
    files.retain(|_, file| {
        let queued =
            file.samples.first().is_some_and(|sample| sample.request.source.as_deref() == Some(SOURCE));
        if queued {
            samples.append(&mut file.samples);
        }
        !queued
    });
    samples
}

/// 会话日志记录了同一次调用时以日志为准，不受两者入账顺序影响。
pub(super) fn unlogged(agent: &str, mut queued: Vec<Sample>, logged: &[Sample]) -> Vec<Sample> {
    if agent == "claude" {
        // 事件不含响应 ID，每条日志请求最多抵消一个事件。
        let mut candidates: Vec<_> = logged.iter().collect();
        queued.sort_by_key(|sample| sample.timestamp);
        queued.retain(|sample| {
            let matched = candidates
                .iter()
                .enumerate()
                .filter(|(_, logged)| same_claude_call(sample, logged))
                .min_by_key(|(_, logged)| logged.timestamp.abs_diff(sample.timestamp))
                .map(|(index, _)| index);
            if let Some(index) = matched {
                candidates.swap_remove(index);
            }
            matched.is_none()
        });
        return queued;
    }
    let keys: HashSet<_> = logged.iter().map(|sample| sample.key.as_str()).collect();
    let calls: HashSet<_> = logged.iter().filter_map(session_request).collect();
    queued.retain(|sample| {
        !keys.contains(sample.key.as_str())
            && session_request(sample).is_none_or(|call| !calls.contains(&call))
    });
    queued
}

fn session_request(sample: &Sample) -> Option<(&str, &str)> {
    Some((sample.session.as_str(), sample.request.request_id.as_deref()?))
}

fn same_claude_call(queued: &Sample, logged: &Sample) -> bool {
    let counts = |tokens: &Tokens| {
        (tokens.input_tokens, tokens.output_tokens, tokens.cache_read_tokens, tokens.cache_write_tokens)
    };
    logged.timestamp.abs_diff(queued.timestamp) <= CLAUDE_LOG_WINDOW_MS
        && logged.session == queued.session
        && logged.model == queued.model
        && counts(&logged.tokens) == counts(&queued.tokens)
}
