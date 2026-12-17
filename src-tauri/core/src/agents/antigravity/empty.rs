//! 只清理已初始化但从未使用的独立 CLI 会话；列表统计不足以作为永久删除的依据。
use super::{annotations, candidate_files, catalog_in, cli, conversation_dirs, proto::Message, storage, summaries, summary, AntigravitySource};
use super::deletion::{self, Cli, ACTIVE_CONVERSATION, PROJECT_CHANGED, ROOT_CHANGED};
use crate::agents::{
    deletion::{EmptySessionCleanup, EmptySessionPreview, EmptySessionPreviewTarget, EmptySessionTarget, Outcome, PreserveUsage},
    ms_to_iso, present, scanning::sqlite_snapshot, search::SessionRef, CatalogFilter,
};
use rusqlite::{config::DbConfig, Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::Metadata;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const MIN_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// 每个写锁占用多个文件句柄，分批清理以限制同时打开的数量。
const BATCH_SIZE: usize = 32;
const NO_MANAGED_ROOT: &str = "未找到 agy 管理的 Antigravity CLI 会话目录";
const NO_LONGER_EMPTY: &str = "无法确认 Antigravity 会话仍为空，已保留";

impl EmptySessionCleanup for AntigravitySource {
    fn preview(&self) -> Result<EmptySessionPreview, String> {
        let (_, home) = cli()?;
        preview(&home, &conversation_dirs())
    }

    fn delete(
        &self,
        targets: &[EmptySessionTarget],
        preserve: &mut dyn PreserveUsage,
        outcome: &mut Outcome<'_>,
    ) -> Result<(), String> {
        let (bin, home) = cli()?;
        delete(&bin, &home, &conversation_dirs(), targets, preserve, outcome)
    }
}

pub(super) fn preview(home: &Path, roots: &[PathBuf]) -> Result<EmptySessionPreview, String> {
    let root = deletion::managed_root(home, roots).ok_or(NO_MANAGED_ROOT)?;
    let filter = CatalogFilter { include_empty: true, include_archived: false };
    let mut catalog = catalog_in(roots, filter, &|| false)?;
    catalog.sessions.retain(|meta| meta.is_empty());
    let mut targets = Vec::new();
    let evidence = match Evidence::read(&root, roots) {
        Ok(evidence) => evidence,
        Err(error) => {
            catalog.warnings.push(error);
            return Ok(EmptySessionPreview { catalog, targets });
        }
    };
    // 其他数据目录的会话不归 agy 管理，即使 CLI 索引残留同名记录也无需核对。
    let managed = catalog.sessions.iter()
        .filter(|meta| meta.source_files.first().and_then(|path| path.parent()) == Some(root.as_path()));
    for meta in managed {
        match evidence.verify(&meta.session_id) {
            Ok(Some(verified)) => targets.push(EmptySessionPreviewTarget {
                target: EmptySessionTarget { session: SessionRef::from(meta), revision: verified.revision },
                reason: "仅有初始化记录，未开始对话",
                modified_at: ms_to_iso(verified.modified_secs.saturating_mul(1000)),
            }),
            Ok(None) => {}
            Err(error) => catalog.warnings.push(error),
        }
    }
    Ok(EmptySessionPreview { catalog, targets })
}

pub(super) fn delete(
    bin: &Path,
    home: &Path,
    roots: &[PathBuf],
    targets: &[EmptySessionTarget],
    preserve: &mut dyn PreserveUsage,
    outcome: &mut Outcome<'_>,
) -> Result<(), String> {
    let cli = Cli::new(bin, home)?;
    for batch in targets.chunks(BATCH_SIZE) {
        delete_batch(&cli, home, roots, batch, preserve, outcome)?;
    }
    Ok(())
}

fn delete_batch(
    cli: &Cli<'_>,
    home: &Path,
    roots: &[PathBuf],
    targets: &[EmptySessionTarget],
    preserve: &mut dyn PreserveUsage,
    outcome: &mut Outcome<'_>,
) -> Result<(), String> {
    let root = deletion::managed_root(home, roots).ok_or(NO_MANAGED_ROOT)?;
    let evidence = Evidence::read(&root, roots)?;
    let mut planned = Vec::new();
    for target in targets {
        let prepared = evidence.recheck(target).and_then(|path| {
            let unchanged = preserve.save(std::slice::from_ref(&path))?;
            Ok((path, unchanged))
        });
        match prepared {
            Ok((path, unchanged)) => planned.push((target, path, unchanged)),
            Err(error) => outcome.fail(&target.session, error),
        }
    }
    if planned.is_empty() {
        return Ok(());
    }

    let ids = planned.iter().map(|(target, _, _)| target.session.session_id.as_str()).collect();
    let preview = cli.preview(&ids)?;
    // 即使父子会话都在名单中也不能继续：复核剔除子会话后，agy 仍会随父会话删除它。
    if preview.nested {
        return Err("agy 识别出待清理会话存在父子关系，空会话已保留".into());
    }
    if deletion::managed_root(home, roots).as_ref() != Some(&root) {
        return Err(ROOT_CHANGED.into());
    }
    // 先锁定会话库再读取索引和复核，之后到 agy 退出前都不会有新的写入。
    let mut reserved = Vec::new();
    for (target, path, unchanged) in planned {
        let lock = if preview.ids.contains(&target.session.session_id) { reserve(&path) } else { Err(ACTIVE_CONVERSATION.into()) };
        match lock {
            Ok(lock) => reserved.push((target, unchanged, lock)),
            Err(error) => outcome.fail(&target.session, error),
        }
    }
    if reserved.is_empty() {
        return Ok(());
    }
    let evidence = Evidence::read(&root, roots)?;
    let mut confirmed = Vec::new();
    let mut locks = Vec::new();
    for (target, unchanged, lock) in reserved {
        match evidence.recheck(target).and_then(|path| unchanged().map(|()| path)) {
            Ok(path) => {
                confirmed.push((&target.session, vec![(target.session.clone(), path)]));
                locks.push(lock);
            }
            Err(error) => outcome.fail(&target.session, error),
        }
    }
    if !confirmed.is_empty() {
        cli.delete(confirmed, outcome);
    }
    drop(locks);
    Ok(())
}

/// 占用会话库的写锁但不写入，返回的连接关闭时释放。未提交的写入对只读快照不可见，只能靠锁冲突发现。
fn reserve(path: &Path) -> Result<Connection, String> {
    // 以读写方式打开可能回放残留日志，先确认没有日志内容。
    database_file(path)?.ok_or(NO_LONGER_EMPTY)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let lock = || -> rusqlite::Result<Connection> {
        let connection = Connection::open_with_flags(path, flags)?;
        connection.busy_timeout(Duration::ZERO)?;
        // 保留的会话不能因这里关闭连接而合并或删除 WAL。
        connection.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
        connection.execute_batch("BEGIN IMMEDIATE")?;
        Ok(connection)
    };
    lock().map_err(|error| format!("无法锁定 Antigravity 会话库，会话可能仍在使用，已保留：{error}"))
}

struct Verified {
    path: PathBuf,
    revision: String,
    modified_secs: i64,
}

/// 被其他会话分叉引用的会话，含已归档的分支。分叉来源只记录在分支自己的会话库中。
fn fork_parents(root: &Path, roots: &[PathBuf]) -> Result<HashSet<String>, String> {
    let mut parents = HashSet::new();
    for dir in roots {
        let mut errors = Vec::new();
        for path in candidate_files(std::slice::from_ref(dir), &mut errors) {
            match summary(&path) {
                Ok((meta, _)) => parents.extend(meta.fork.and_then(|fork| fork.parent_id)),
                Err(error) => errors.push(error),
            }
        }
        // agy 目录读取不全时不能断定没有分支；其他目录的损坏文件不阻断 CLI 会话清理。
        if let Some(error) = errors.into_iter().next().filter(|_| dir.as_path() == root) {
            return Err(format!("无法核对 Antigravity 分支关系，空会话已保留：{error}"));
        }
    }
    Ok(parents)
}

/// 分支引用及同一索引快照中的会话信息和空会话候选。
struct Evidence<'a> {
    root: &'a Path,
    roots: &'a [PathBuf],
    index: summaries::Index,
    unused: HashSet<String>,
}

impl<'a> Evidence<'a> {
    fn read(root: &'a Path, roots: &'a [PathBuf]) -> Result<Self, String> {
        // 先扫描分支，最后读取索引，保持索引证据最新。
        let fork_parents = fork_parents(root, roots)?;
        let path = deletion::index_path(root)?;
        let (index, mut unused) = sqlite_snapshot(&path, |connection| {
            Ok((summaries::load(connection)?, unused_ids(connection)?))
        })
        .map_err(|error| format!("无法核对 Antigravity 空会话索引 {}：{error}", path.display()))?;
        unused.retain(|id| !fork_parents.contains(id));
        Ok(Self { root, roots, index, unused })
    }

    fn recheck(&self, target: &EmptySessionTarget) -> Result<PathBuf, String> {
        let Verified { path, revision, .. } = self.verify(&target.session.session_id)?.ok_or(NO_LONGER_EMPTY)?;
        if revision != target.revision {
            return Err("Antigravity 会话在预览后已变化，请重新扫描后再清理".into());
        }
        let (mut meta, _) = summary(&path)?;
        summaries::apply(&mut meta, &path, &self.index);
        if meta.project_dir != target.session.project_dir {
            return Err(PROJECT_CHANGED.into());
        }
        Ok(path)
    }

    fn verify(&self, id: &str) -> Result<Option<Verified>, String> {
        // annotations 保存归档、标题等用户状态，有记录就保留会话。
        if !self.unused.contains(id) || present(&annotations::path(self.root, id))? {
            return Ok(None);
        }
        let path = deletion::locate(self.root, self.roots, id)?;
        let Some(file) = database_file(&path)? else { return Ok(None) };
        let old = file.modified().is_ok_and(|time| {
            SystemTime::now().duration_since(time).is_ok_and(|age| age >= MIN_AGE)
        });
        if !old || !never_used(&path, id)? {
            return Ok(None);
        }
        let verified = revision(&path, &file);
        if database_file(&path)?.is_none_or(|after| revision(&path, &after) != verified) {
            return Ok(None);
        }
        Ok(Some(Verified { path, revision: verified, modified_secs: file.mtime() }))
    }
}

/// 没有其他硬链接、也没有待合并日志的会话库。只读打开旧会话会重建零字节 WAL，不代表有新内容。
fn database_file(path: &Path) -> Result<Option<Metadata>, String> {
    let error = |error| format!("无法核对 Antigravity 会话库 {}：{error}", path.display());
    for extension in ["db-wal", "db-journal"] {
        match path.with_extension(extension).symlink_metadata() {
            Ok(log) if !log.is_file() || log.nlink() != 1 || log.len() > 0 => return Ok(None),
            Ok(_) => {}
            Err(missing) if missing.kind() == ErrorKind::NotFound => {}
            Err(other) => return Err(error(other)),
        }
    }
    let file = path.symlink_metadata().map_err(error)?;
    Ok((file.is_file() && file.nlink() == 1).then_some(file))
}

fn revision(path: &Path, file: &Metadata) -> String {
    let mut digest = Sha256::new();
    digest.update(path.as_os_str().as_encoded_bytes());
    for value in [file.dev(), file.ino(), file.len(), file.mtime() as u64, file.mtime_nsec() as u64,
        file.ctime() as u64, file.ctime_nsec() as u64] {
        digest.update(value.to_le_bytes());
    }
    format!("antigravity-empty:{:x}", digest.finalize())
}

/// 索引确认空闲、从未输入且没有父子或侧问关系的会话。缺少任一表或字段时查询失败，不猜测旧格式。
fn unused_ids(connection: &Connection) -> storage::ReadResult<HashSet<String>> {
    let mut stmt = connection.prepare(
        "SELECT conversation_id FROM conversation_summaries
         WHERE coalesce(title, '') = '' AND coalesce(preview, '') = '' AND coalesce(parent_conversation_id, '') = ''
         AND coalesce(agent_name, '') = '' AND coalesce(battle_id, '') = '' AND coalesce(group_id, '') = ''
         AND status = 'CASCADE_RUN_STATUS_IDLE' AND not_fully_idle = 0
         AND nesting_depth = 0 AND step_count = 0 AND last_user_input_step_index = -1
         AND last_modified_time = '0001-01-01 00:00:00+00:00'
         AND last_user_input_time = '0001-01-01 00:00:00+00:00'
         AND CASE WHEN json_valid(workspace_uris) THEN json_type(workspace_uris) = 'array' ELSE 0 END
         AND conversation_id IN (SELECT conversation_id FROM conversation_summaries GROUP BY conversation_id HAVING count(*) = 1)
         AND conversation_id NOT IN (
             SELECT trim(parent_conversation_id) FROM conversation_summaries WHERE trim(parent_conversation_id) <> ''
             UNION SELECT conversation_id FROM conversation_parents WHERE trim(parent_id) <> ''
             UNION SELECT trim(parent_id) FROM conversation_parents WHERE trim(parent_id) <> '')",
    )?;
    let ids = stmt.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// 会话库已初始化且与文件名一致，没有任何步骤、生成、执行、对战或引用记录。
fn never_used(path: &Path, id: &str) -> Result<bool, String> {
    storage::read(path, |connection, _| {
        let unused: bool = connection.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM steps) AND NOT EXISTS(SELECT 1 FROM gen_metadata)
                AND NOT EXISTS(SELECT 1 FROM executor_metadata) AND NOT EXISTS(SELECT 1 FROM battle_mode_infos)
                AND NOT EXISTS(SELECT 1 FROM parent_references)
                AND (SELECT count(*) FROM trajectory_meta) = 1
                AND EXISTS(SELECT 1 FROM trajectory_meta WHERE cascade_id = ?1 AND trajectory_type = ?2)
                AND (SELECT count(*) FROM trajectory_metadata_blob) = 1
                AND EXISTS(SELECT 1 FROM trajectory_metadata_blob WHERE id = 'main' AND length(data) > 0)",
            rusqlite::params![id, storage::CONVERSATION_TRAJECTORY],
            |row| row.get(0),
        )?;
        if !unused {
            return Ok(false);
        }
        let data: Vec<u8> = connection.query_row("SELECT data FROM trajectory_metadata_blob", [], |row| row.get(0))?;
        let metadata = Message::decode(&data)?;
        let initialized = metadata.millis(2)?.is_some_and(|created| created > 0);
        // 字段 5 和 8 分别记录父会话和子智能体，存在但无法解析时也不能视为独立会话。
        let independent = metadata.repeated(5).next().is_none() && metadata.repeated(8).next().is_none();
        Ok(initialized && independent)
    })
}
