//! 不持久化会话的用量采集组件，仅安装在本机，由用户按来源开启和移除。
//! 组件在 Agent 进程内把每次请求的计量写入各自的 inbox，应用无需运行。

mod claude;
pub(crate) mod codex;
mod extension;

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs::{self, DirBuilder, Permissions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const AGENTS: [&str; 4] = ["codex", "claude", "pi", "opencode"];
const SIGNATURE: &str = "// Managed by Agent Session Manager. sha256:";

/// 安装可能持续数秒，读取状态时等待它结束，避免返回中间状态。
static ACCESS: Mutex<()> = Mutex::new(());

#[derive(Serialize)]
pub struct UsageIntegration {
    agent: String,
    enabled: bool,
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    issue: Option<String>,
}

#[derive(Debug, PartialEq)]
enum State {
    Disabled,
    Enabled,
    /// 仍有本组件的安装，但不完整、被停用或与当前应用不一致。
    Outdated,
}

trait Integration {
    fn path(&self) -> &Path;
    /// Err 为需要用户处理的冲突。
    fn state(&self) -> Result<State, String>;
    fn install(&self) -> Result<(), String>;
    /// 只移除由应用管理的内容，其余原样保留。
    fn uninstall(&self) -> Result<(), String>;
}

fn find(agent: &str) -> Result<Box<dyn Integration>, String> {
    let integration: Box<dyn Integration> = match agent {
        "codex" => Box::new(codex::Codex::locate()?),
        "claude" => Box::new(claude::Claude::locate()?),
        "pi" => Box::new(extension::Extension::pi()?),
        "opencode" => Box::new(extension::Extension::opencode()?),
        _ => return Err(format!("该 Agent 不支持采集组件：{agent}")),
    };
    Ok(integration)
}

fn describe(agent: &str, integration: &dyn Integration) -> UsageIntegration {
    let (enabled, issue) = match integration.state() {
        Ok(State::Disabled) => (false, None),
        Ok(State::Enabled) => (true, None),
        Ok(State::Outdated) => (true, Some("采集组件未完整启用或与当前应用不一致，请移除后重新启用".into())),
        Err(issue) => (false, Some(issue)),
    };
    UsageIntegration {
        agent: agent.into(),
        enabled,
        path: integration.path().to_string_lossy().into_owned(),
        issue,
    }
}

pub fn list() -> Vec<UsageIntegration> {
    let _guard = ACCESS.lock().unwrap_or_else(|error| error.into_inner());
    AGENTS
        .into_iter()
        .map(|agent| match find(agent) {
            Ok(integration) => describe(agent, integration.as_ref()),
            Err(issue) => UsageIntegration {
                agent: agent.into(),
                enabled: false,
                path: String::new(),
                issue: Some(issue),
            },
        })
        .collect()
}

pub fn set(agent: &str, enabled: bool) -> Result<UsageIntegration, String> {
    let _guard = ACCESS.lock().unwrap_or_else(|error| error.into_inner());
    let integration = find(agent)?;
    if enabled {
        private_dir(&inbox(agent)?)?;
        integration.install()?;
    } else {
        integration.uninstall()?;
    }
    let status = describe(agent, integration.as_ref());
    if status.enabled != enabled {
        return Err(status.issue.unwrap_or_else(|| "采集组件的状态未改变，请重试".into()));
    }
    Ok(status)
}

fn app_dir() -> Result<PathBuf, String> {
    Ok(dirs::data_dir().ok_or("无法定位应用数据目录")?.join("Agent Session Manager"))
}

fn inbox(agent: &str) -> Result<PathBuf, String> {
    Ok(app_dir()?.join("ephemeral").join(agent))
}

fn render(template: &str, agent: &str) -> Result<String, String> {
    let inbox = inbox(agent)?;
    let literal = serde_json::to_string(&inbox).map_err(|_| "应用数据目录不是有效的 UTF-8 路径")?;
    Ok(template.replace("__ASM_INBOX__", &literal))
}

/// 首行记录正文摘要，据此识别任何版本写入且未被用户修改的脚本。
fn signed(body: &str) -> String {
    format!("{SIGNATURE}{:x}\n{body}", Sha256::digest(body))
}

fn is_signed(content: &str) -> bool {
    content.split_once('\n').is_some_and(|(_, body)| content == signed(body))
}

fn env_value(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn config_root(configured: Option<&str>, default: &str) -> Result<PathBuf, String> {
    let home = dirs::home_dir().ok_or("无法定位用户主目录")?;
    let root = match configured {
        None => home.join(default),
        Some("~") => home,
        Some(value) => match value.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(value),
        },
    };
    if !root.is_absolute() {
        return Err(format!("配置目录必须是绝对路径：{}", root.display()));
    }
    Ok(root)
}

fn private_dir(dir: &Path) -> Result<(), String> {
    let failed = |error: std::io::Error| format!("无法创建目录 {}：{error}", dir.display());
    DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(failed)?;
    if !fs::symlink_metadata(dir).map_err(failed)?.is_dir() {
        return Err(format!("目录不能是符号链接：{}", dir.display()));
    }
    fs::set_permissions(dir, Permissions::from_mode(0o700)).map_err(failed)
}

fn read_optional(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("无法读取 {}：{error}", path.display())),
    }
}

/// 原子替换文件，保留符号链接和原有权限，新文件仅当前用户可读写。
fn write_atomic(path: &Path, content: &str) -> Result<(), String> {
    let write = || -> std::io::Result<()> {
        let target = match path.canonicalize() {
            Err(error) if error.kind() == ErrorKind::NotFound && !path.is_symlink() => path.to_path_buf(),
            resolved => resolved?,
        };
        let parent = target.parent().ok_or(ErrorKind::InvalidInput)?;
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.write_all(content.as_bytes())?;
        if let Ok(metadata) = target.metadata() {
            file.as_file().set_permissions(metadata.permissions())?;
        }
        file.as_file().sync_all()?;
        file.persist(&target)?;
        Ok(())
    };
    write().map_err(|error| format!("无法写入 {}：{error}", path.display()))
}
