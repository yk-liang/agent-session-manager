//! Codex 的 PostModelRequest hook：由应用自身的可执行文件读取 stdin，仅记录不持久化会话的 Token 数。

use super::{config_root, env_value, inbox, private_dir, read_optional, write_atomic, Integration, State};
use crate::updater::preflight::is_app_translocated;
use serde_json::{json, Map, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const CAPTURE_FLAG: &str = "--capture-codex-usage";
const EVENT: &str = "PostModelRequest";
const COMMAND_END: &str = " --capture-codex-usage >/dev/null 2>&1 || true";
const INVALID_CONFIG: &str = "hooks.json 的结构无法识别，请先检查该文件";
const MAX_INPUT: u64 = 8 * 1024 * 1024;
const TOKEN_FIELDS: [&str; 7] = [
    "input_tokens",
    "cached_input_tokens",
    "cache_write_input_tokens",
    "cache_creation_input_tokens",
    "output_tokens",
    "reasoning_output_tokens",
    "total_tokens",
];

/// 采集失败不能影响 Codex，因此始终静默并返回 0。
pub fn capture_if_requested() -> Option<i32> {
    if std::env::args_os().nth(1)? != CAPTURE_FLAG {
        return None;
    }
    let _ = capture();
    Some(0)
}

fn capture() -> Option<()> {
    let mut input = Vec::new();
    std::io::stdin().lock().take(MAX_INPUT + 1).read_to_end(&mut input).ok()?;
    if input.len() as u64 > MAX_INPUT {
        return None;
    }
    let at = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_millis() as i64;
    let record = record(&serde_json::from_slice(&input).ok()?, at)?;
    let inbox = inbox("codex").ok()?;
    private_dir(&inbox).ok()?;
    let mut file = tempfile::Builder::new().prefix(&format!("{at}-")).tempfile_in(&inbox).ok()?;
    file.write_all(record.to_string().as_bytes()).ok()?;
    let target = file.path().with_extension("json");
    file.persist_noclobber(target).ok()?;
    Some(())
}

fn record(input: &Value, at: i64) -> Option<Value> {
    // 字段缺失时无法确认会话未持久化，只有明确的 null 才采集。
    if !input.get("transcript_path")?.is_null() {
        return None;
    }
    let text = |key: &str| input[key].as_str().filter(|value| !value.is_empty());
    let session = text("thread_id").or_else(|| text("session_id"))?;
    let id = match text("response_id") {
        Some(id) => id.to_owned(),
        None => format!("{}:{}", text("request_id")?, input["attempt_number"].as_u64()?),
    };
    let usage: Map<String, Value> = TOKEN_FIELDS
        .into_iter()
        .filter_map(|field| {
            let count = input["token_usage"][field].as_u64()?;
            Some((field.to_owned(), Value::from(count)))
        })
        .collect();
    if usage.values().all(|count| count.as_u64() == Some(0)) {
        return None;
    }
    let mut record = json!({
        "v": 1,
        "session": session,
        "id": id,
        "model": text("model").unwrap_or("unknown"),
        "at": at,
        "usage": usage,
    });
    if matches!(text("status"), Some("failed" | "error")) {
        record["failed"] = true.into();
    }
    Some(record)
}

pub struct Codex {
    config: PathBuf,
    executable: PathBuf,
}

impl Codex {
    pub fn locate() -> Result<Self, String> {
        Ok(Self {
            config: config_root(env_value("CODEX_HOME").as_deref(), ".codex")?.join("hooks.json"),
            executable: std::env::current_exe().map_err(|error| format!("无法定位当前应用：{error}"))?,
        })
    }

    /// Codex 使用用户的登录 shell 执行命令，这里只用 POSIX shell 与 fish 都支持的语法。
    fn command(&self) -> Result<String, String> {
        let executable = self.executable.to_str().ok_or("应用路径不是有效的 UTF-8")?;
        let quoted = asm_core::shell_quote(executable);
        Ok(format!("[ ! -x {quoted} ] || {quoted}{COMMAND_END}"))
    }

    fn update(&self, edit: impl FnOnce(&mut Value) -> Result<(), String>) -> Result<(), String> {
        let original = read_optional(&self.config)?;
        let current = parse(original.as_deref())?;
        let mut updated = current.clone();
        edit(&mut updated)?;
        if updated == current {
            return Ok(());
        }
        let content = serde_json::to_string_pretty(&updated).map_err(|error| error.to_string())?;
        if read_optional(&self.config)? != original {
            return Err("hooks.json 刚被其他程序修改，请重试".into());
        }
        write_atomic(&self.config, &format!("{content}\n"))
    }
}

impl Integration for Codex {
    fn path(&self) -> &Path {
        &self.config
    }

    fn state(&self) -> Result<State, String> {
        let mut config = parse(read_optional(&self.config)?.as_deref())?;
        let command = self.command()?;
        let mut state = State::Disabled;
        for handler in owned_handlers(groups(&mut config)?) {
            if handler["command"] == command.as_str() {
                return Ok(State::Enabled);
            }
            state = State::Outdated;
        }
        Ok(state)
    }

    fn install(&self) -> Result<(), String> {
        if is_app_translocated(&self.executable) {
            return Err("请先将应用移至「应用程序」文件夹并重新打开，再安装采集组件".into());
        }
        let command = self.command()?;
        self.update(|config| {
            let groups = groups(config)?;
            let mut installed = false;
            for handler in owned_handlers(groups) {
                handler["command"] = command.as_str().into();
                installed = true;
            }
            if !installed {
                groups.push(json!({
                    "hooks": [{ "type": "command", "command": command, "timeout": 5 }]
                }));
            }
            Ok(())
        })
    }

    fn uninstall(&self) -> Result<(), String> {
        if self.state()? == State::Disabled {
            return Ok(());
        }
        self.update(|config| {
            let groups = groups(config)?;
            groups.retain_mut(|group| {
                let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                    return true;
                };
                let before = handlers.len();
                handlers.retain(|handler| !is_owned(handler));
                before == handlers.len() || !handlers.is_empty()
            });
            if groups.is_empty() {
                if let Some(hooks) = config["hooks"].as_object_mut() {
                    hooks.retain(|event, _| event != EVENT);
                }
            }
            Ok(())
        })
    }
}

fn parse(content: Option<&str>) -> Result<Value, String> {
    match content.filter(|content| !content.trim().is_empty()) {
        None => Ok(json!({})),
        Some(content) => serde_json::from_str(content)
            .map_err(|error| format!("hooks.json 不是有效的 JSON，请先修复：{error}")),
    }
}

fn groups(config: &mut Value) -> Result<&mut Vec<Value>, String> {
    config
        .as_object_mut()
        .ok_or(INVALID_CONFIG)?
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or(INVALID_CONFIG)?
        .entry(EVENT)
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| INVALID_CONFIG.into())
}

fn owned_handlers(groups: &mut [Value]) -> impl Iterator<Item = &mut Value> {
    groups
        .iter_mut()
        .filter_map(|group| group.get_mut("hooks")?.as_array_mut())
        .flatten()
        .filter(|handler| is_owned(handler))
}

/// 仅匹配 `Codex::command` 生成的完整命令，应用路径可以不同。
fn is_owned(handler: &Value) -> bool {
    handler["command"]
        .as_str()
        .and_then(|command| command.strip_prefix("[ ! -x ")?.strip_suffix(COMMAND_END)?.split_once(" ] || "))
        .is_some_and(|(checked, executed)| checked == executed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn hook_changes_keep_every_other_setting() {
        let dir = tempfile::tempdir().unwrap();
        let mut codex =
            Codex { config: dir.path().join("hooks.json"), executable: dir.path().join("it's old/asm") };
        let original = json!({
            "description": "mine",
            "hooks": {
                "Stop": [{ "hooks": [{ "type": "command", "command": "say done" }] }],
                "PostModelRequest": [{ "matcher": "x", "hooks": [{ "type": "command", "command": "mine" }] }]
            }
        });
        fs::write(&codex.config, original.to_string()).unwrap();
        let read = |codex: &Codex| -> Value {
            serde_json::from_str(&fs::read_to_string(&codex.config).unwrap()).unwrap()
        };

        codex.install().unwrap();
        assert_eq!(codex.state(), Ok(State::Enabled));
        codex.executable = dir.path().join("moved/asm");
        assert_eq!(codex.state(), Ok(State::Outdated));
        codex.install().unwrap();
        assert_eq!(codex.state(), Ok(State::Enabled));
        let installed = read(&codex);
        assert_eq!(installed["hooks"][EVENT].as_array().unwrap().len(), 2);
        assert_eq!(installed["hooks"][EVENT][0], original["hooks"][EVENT][0]);

        codex.uninstall().unwrap();
        assert_eq!(read(&codex), original);

        fs::remove_file(&codex.config).unwrap();
        codex.uninstall().unwrap();
        assert!(!codex.config.exists());

        for invalid in ["{ broken", r#"{"hooks":[]}"#] {
            fs::write(&codex.config, invalid).unwrap();
            assert!(codex.state().is_err());
            assert!(codex.install().is_err());
            assert_eq!(fs::read_to_string(&codex.config).unwrap(), invalid);
        }
    }

    #[test]
    fn hook_command_is_silent_and_successful_with_or_without_the_app() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let codex = Codex { config: dir.path().join("hooks.json"), executable: dir.path().join("it's asm") };
        let run = || {
            let output = std::process::Command::new("/bin/sh")
                .args(["-c", &codex.command().unwrap()])
                .output()
                .unwrap();
            assert!(output.status.success() && output.stdout.is_empty() && output.stderr.is_empty());
        };
        run();
        let called = dir.path().join("called");
        fs::write(
            &codex.executable,
            format!("#!/bin/sh\necho \"$1\" | tee '{}'\nexit 3\n", called.display()),
        )
        .unwrap();
        fs::set_permissions(&codex.executable, fs::Permissions::from_mode(0o700)).unwrap();
        run();
        assert_eq!(fs::read_to_string(called).unwrap().trim(), CAPTURE_FLAG);
    }

    #[test]
    fn records_only_token_counts_of_explicitly_unpersisted_sessions() {
        let input = json!({
            "transcript_path": null, "thread_id": "thread", "session_id": "session",
            "request_id": "request", "attempt_number": 2, "model": "gpt", "status": "failed",
            "cwd": "/private", "error": "secret",
            "token_usage": { "input_tokens": 10, "output_tokens": 2, "total_tokens": -1, "note": "secret" }
        });
        assert_eq!(
            record(&input, 7),
            Some(json!({
                "v": 1, "session": "thread", "id": "request:2", "model": "gpt", "at": 7,
                "usage": { "input_tokens": 10, "output_tokens": 2 }, "failed": true
            }))
        );

        let mut completed = input.clone();
        completed["response_id"] = "response".into();
        completed["status"] = "completed".into();
        let completed = record(&completed, 7).unwrap();
        assert_eq!(completed["id"], "response");
        assert!(completed.get("failed").is_none());

        let mut persisted = input.clone();
        persisted["transcript_path"] = "/sessions/rollout.jsonl".into();
        assert_eq!(record(&persisted, 7), None);
        let mut unknown = input.clone();
        unknown.as_object_mut().unwrap().remove("transcript_path");
        assert_eq!(record(&unknown, 7), None);
        let mut unmetered = input;
        unmetered["token_usage"] = Value::Null;
        assert_eq!(record(&unmetered, 7), None);
    }
}
