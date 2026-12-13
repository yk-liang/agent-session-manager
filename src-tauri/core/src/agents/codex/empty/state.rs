use super::Verified;
use crate::agents::{
    present,
    scanning::{sqlite_snapshot, sqlite_wal_path},
};
use rusqlite::{Connection, OptionalExtension};
use std::collections::HashSet;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use super::super::{
    deletion::verify_rollout_path, escape_cwd, load_thread_names_in, sqlite_home, thread::STATE_DB,
    HISTORY_DB,
};

type DbResult<T> = Result<T, Box<dyn std::error::Error>>;

pub(super) fn retain_verified(
    home: &Path,
    cutoff: SystemTime,
    candidates: &mut Vec<Verified>,
) -> Result<(), String> {
    if candidates.is_empty() {
        return Ok(());
    }
    let cutoff = cutoff
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "无法确认 Codex 会话最后更新时间")?;
    let cutoff_ms =
        i64::try_from(cutoff.as_millis()).map_err(|_| "无法确认 Codex 会话最后更新时间")?;
    let directory = sqlite_home(home);
    filter(&directory.join(STATE_DB), candidates, |db, entries| {
        keep_indexed(db, entries, cutoff_ms)
    })?;
    for (db, tables) in [
        (
            HISTORY_DB,
            &["thread_turns", "thread_items", "thread_realtime_items"][..],
        ),
        (
            "goals_1.sqlite",
            &["thread_goals", "thread_goal_continuation_deferrals"][..],
        ),
        ("queue_1.sqlite", &["queued_items"][..]),
    ] {
        let path = directory.join(db);
        if present(&path)? {
            filter(&path, candidates, |db, entries| {
                // 前两个历史表及各库的首表是已知基础表。新版补充表仅在确实不存在时跳过。
                for (index, table) in tables.iter().enumerate() {
                    let required = index == 0 || *table == "thread_items";
                    if required || table_exists(db, table)? {
                        exclude_matches(
                            db,
                            entries,
                            &format!("SELECT 1 FROM {table} WHERE thread_id = ?1 LIMIT 1"),
                        )?;
                    }
                }
                Ok(())
            })?;
        } else if present(&sqlite_wal_path(&path))? || present(&path.with_extension("sqlite-shm"))?
        {
            return Err(format!("Codex 索引 {db} 不完整，无法核对空会话"));
        }
    }
    if sqlite_home(home) != directory {
        return Err("Codex 数据库目录已变化，请刷新后重试".into());
    }
    let mut warnings = Vec::new();
    let titles = load_thread_names_in(home, &mut warnings);
    if let Some(warning) = warnings.into_iter().next() {
        return Err(warning);
    }
    candidates.retain(|entry| {
        titles
            .get(&entry.target.session.session_id)
            .is_none_or(|title| title.trim().is_empty())
    });
    Ok(())
}

fn filter(
    path: &Path,
    candidates: &mut Vec<Verified>,
    run: impl FnOnce(&Connection, &mut Vec<Verified>) -> DbResult<()>,
) -> Result<(), String> {
    if candidates.is_empty() {
        return Ok(());
    }
    sqlite_snapshot(path, |db| run(db, candidates))
        .map_err(|error| format!("无法核对 Codex 空会话索引 {path:?}：{error}"))
}

fn keep_indexed(db: &Connection, entries: &mut Vec<Verified>, cutoff_ms: i64) -> DbResult<()> {
    let columns = db
        .prepare("PRAGMA table_info(threads)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    // 旧版没有置顶、归组等字段。字段存在时必须核对；首条用户消息、用量和更新时间始终必查。
    let optional_checks = [
        ("is_pinned", "AND coalesce(is_pinned, 0) = 0"),
        ("name", "AND coalesce(trim(name), '') = ''"),
        ("title", "AND coalesce(trim(title), '') = ''"),
        ("preview", "AND coalesce(trim(preview), '') = ''"),
        ("thread_section_id", "AND thread_section_id IS NULL"),
        ("created_at_ms", "AND coalesce(created_at_ms, 0) <= ?2"),
        ("updated_at_ms", "AND coalesce(updated_at_ms, 0) <= ?2"),
        ("recency_at", "AND coalesce(recency_at, 0) <= ?2 / 1000"),
        ("recency_at_ms", "AND coalesce(recency_at_ms, 0) <= ?2"),
    ];
    let conditions = optional_checks
        .into_iter()
        .filter(|(column, _)| columns.contains(*column))
        .map(|(_, condition)| condition)
        .collect::<Vec<_>>()
        .join(" ");
    let mut find = db.prepare(&format!(
        "SELECT rollout_path, cwd FROM threads
         WHERE id = ?1 AND archived = 0 AND has_user_event = 0 AND tokens_used = 0
         AND coalesce(trim(first_user_message), '') = '' AND created_at <= ?2 / 1000 AND updated_at <= ?2 / 1000
         AND (SELECT count(*) FROM threads WHERE id = ?1) = 1
         AND NOT EXISTS(SELECT 1 FROM threads AS other WHERE other.id != ?1 AND other.rollout_path = threads.rollout_path)
         {conditions}"
    ))?;
    let mut verified = Vec::new();
    for entry in entries.drain(..) {
        let session = &entry.target.session;
        let row = find
            .query_row(rusqlite::params![session.session_id, cutoff_ms], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .optional()?;
        if let Some((path, cwd)) = row {
            if Path::new(&path).is_absolute()
                && Path::new(&cwd).is_absolute()
                && escape_cwd(&cwd) == session.project_dir
                && verify_rollout_path(Path::new(&path), std::slice::from_ref(&entry.path)).is_ok()
            {
                verified.push(entry);
            }
        }
    }
    *entries = verified;
    if columns.contains("attached_thread_parent_id") {
        exclude_matches(
            db,
            entries,
            "SELECT 1 FROM threads WHERE attached_thread_parent_id = ?1
            OR (id = ?1 AND attached_thread_parent_id IS NOT NULL) LIMIT 1",
        )?;
    }
    if table_exists(db, "thread_spawn_edges")? {
        exclude_matches(
            db,
            entries,
            "SELECT 1 FROM thread_spawn_edges
            WHERE parent_thread_id = ?1 OR child_thread_id = ?1 LIMIT 1",
        )?;
    }
    if table_exists(db, "thread_attachments")? {
        exclude_matches(
            db,
            entries,
            "SELECT 1 FROM thread_attachments WHERE thread_id = ?1 LIMIT 1",
        )?;
    }
    Ok(())
}

fn table_exists(db: &Connection, name: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)",
        [name],
        |row| row.get(0),
    )
}

fn exclude_matches(db: &Connection, entries: &mut Vec<Verified>, sql: &str) -> DbResult<()> {
    let mut query = db.prepare(sql)?;
    let mut remaining = Vec::new();
    for entry in entries.drain(..) {
        if !query.exists([&entry.target.session.session_id])? {
            remaining.push(entry);
        }
    }
    *entries = remaining;
    Ok(())
}
