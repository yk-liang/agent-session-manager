use super::proto::Message;
use crate::agents::scanning::sqlite_snapshot;
use rusqlite::{Connection, OptionalExtension};
use std::{error::Error, path::Path};

pub(crate) const USER_PROMPT: i64 = 14;
pub(crate) const MODEL_RESPONSE: i64 = 15;
pub(crate) const TOOL_RESULT: i64 = 132;
/// `trajectory_meta.trajectory_type`：普通会话为 4，侧问（Side Question / `/btw`）为 22。
pub(super) const CONVERSATION_TRAJECTORY: i64 = 4;
pub(crate) const SIDE_QUESTION_TRAJECTORY: i64 = 22;

pub(crate) struct ForkSource {
    pub parent_id: String,
    /// 继承自父会话的最后一个步骤序号；`idx <= fork_step` 属于共同历史。
    pub fork_step: i64,
}

pub(crate) type ReadResult<T> = Result<T, Box<dyn Error>>;

pub(crate) struct Schema {
    pub steps: Option<StepColumns>,
    pub generations: bool,
}

pub(crate) struct StepColumns {
    pub status: &'static str,
    pub error: &'static str,
}

pub(crate) fn read<T>(
    path: &Path,
    load: impl FnOnce(&Connection, Schema) -> ReadResult<T>,
) -> Result<T, String> {
    sqlite_snapshot(path, |connection| {
        let steps = if has_table(connection, "steps")? {
            let stmt = connection.prepare("SELECT * FROM steps LIMIT 0")?;
            let columns = stmt.column_names();
            let column = |name: &'static str| if columns.contains(&name) { name } else { "NULL" };
            Some(StepColumns { status: column("status"), error: column("error_details") })
        } else {
            None
        };
        let schema = Schema {
            steps,
            generations: has_table(connection, "gen_metadata")?,
        };
        if schema.steps.is_none() && !schema.generations && path.metadata()?.len() > 0 {
            return Err("缺少会话表".into());
        }
        load(connection, schema)
    })
    .map_err(|error| format!("读取 Antigravity 会话库 {} 失败：{error}", path.display()))
}

fn has_table(connection: &Connection, name: &str) -> rusqlite::Result<bool> {
    connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [name],
        |row| row.get(0),
    )
}

pub(crate) struct Trajectory {
    pub cwd: Option<String>,
    pub created: Option<i64>,
    /// 子智能体的父会话和角色；未指定角色时用子智能体类型。
    pub parent: Option<String>,
    pub role: Option<String>,
}

pub(crate) fn session_id(path: &Path) -> ReadResult<&str> {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| "会话文件名无效".into())
}

pub(super) fn database_size(connection: &Connection) -> ReadResult<u64> {
    let bytes: i64 = connection.query_row(
        "SELECT page_count * page_size FROM pragma_page_count(), pragma_page_size()",
        [],
        |row| row.get(0),
    )?;
    Ok(bytes.max(0) as u64)
}

pub(crate) fn client_id(path: &Path) -> Option<&str> {
    path.parent()?
        .parent()?
        .file_name()?
        .to_str()
        .filter(|name| name.starts_with("antigravity"))
}

pub(crate) fn trajectory_type(connection: &Connection) -> ReadResult<Option<i64>> {
    if !has_table(connection, "trajectory_meta")? {
        return Ok(None);
    }
    Ok(connection
        .query_row("SELECT trajectory_type FROM trajectory_meta LIMIT 1", [], |row| row.get(0))
        .optional()?
        .flatten())
}

/// 读取跨会话分叉来源：同会话回退/重试也会写入 `parent_references`，但指向自身 ID，必须过滤。
/// 多层分叉会保留祖先引用，因此取最后一条指向其他会话的记录作为直接分叉点。
pub(crate) fn fork_source(connection: &Connection, session_id: &str) -> ReadResult<Option<ForkSource>> {
    if !has_table(connection, "parent_references")? {
        return Ok(None);
    }
    let mut stmt = connection.prepare("SELECT data FROM parent_references ORDER BY idx")?;
    let mut rows = stmt.query([])?;
    let mut latest = None;
    while let Some(row) = rows.next()? {
        let blob: Vec<u8> = row.get(0)?;
        let Ok(message) = Message::decode(&blob) else { continue };
        let Some(parent_id) = message.text(6).filter(|&id| id != session_id) else { continue };
        let Some(fork_step) = message.number(2).and_then(|step| i64::try_from(step).ok()) else { continue };
        latest = Some(ForkSource { parent_id: parent_id.to_owned(), fork_step });
    }
    Ok(latest)
}

pub(crate) fn trajectory(connection: &Connection) -> ReadResult<(Trajectory, u64)> {
    let data: Vec<u8> = if has_table(connection, "trajectory_metadata_blob")? {
        connection
            .query_row(
                "SELECT data FROM trajectory_metadata_blob LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let metadata = Message::decode(&data)?;
    // 角色只用于展示，子智能体描述损坏时不应妨碍读取会话和用量。
    let role = metadata.message(8).ok()
        .and_then(|subagent| subagent.text(2).or_else(|| subagent.text(1)).map(str::to_owned));
    Ok((
        Trajectory {
            cwd: workspace(&metadata)?,
            created: metadata.millis(2)?.filter(|&time| time > 0),
            parent: metadata.text(5).map(str::to_owned),
            role,
        },
        data.len() as u64,
    ))
}

fn workspace(trajectory: &Message<'_>) -> std::io::Result<Option<String>> {
    let workspace = trajectory.message(1)?;
    Ok(workspace.text(1).and_then(file_path).or_else(|| trajectory.text(7).and_then(file_path)))
}

pub(super) fn file_path(uri: &str) -> Option<String> {
    let Some(path) = uri
        .strip_prefix("file://")
        .filter(|path| path.starts_with('/'))
    else {
        return uri.starts_with('/').then(|| uri.to_owned());
    };
    let mut decoded = Vec::with_capacity(path.len());
    let mut remaining = path.as_bytes();
    while let Some((&byte, rest)) = remaining.split_first() {
        if byte == b'%' {
            if let Some(value) = rest
                .get(..2)
                .and_then(|hex| std::str::from_utf8(hex).ok())
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
            {
                decoded.push(value);
                remaining = &rest[2..];
                continue;
            }
        }
        decoded.push(byte);
        remaining = rest;
    }
    String::from_utf8(decoded).ok().or_else(|| Some(path.to_owned()))
}
