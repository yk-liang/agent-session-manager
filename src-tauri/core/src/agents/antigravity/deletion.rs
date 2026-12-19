//! 永久删除委托给 agy；应用只确认范围、保存用量并复核结果。
use super::{summaries, summary, CLI_DATA_ROOT};
use crate::agents::deletion::{DeletePolicy, Outcome, PreserveUsage};
use crate::agents::lineage::{Lineage, Node};
use crate::agents::search::SessionRef;
use crate::agents::{present, verify_within_root, TargetKind};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(super) const ACTIVE_CONVERSATION: &str = "待删会话仍在使用。请退出终端中的 agy，再重试删除。";
pub(super) const ROOT_CHANGED: &str = "Antigravity CLI 会话目录已变化，请刷新后重试";
pub(super) const PROJECT_CHANGED: &str = "Antigravity 会话所属项目已变化，请刷新后重试";

/// 会话树的全部成员及其会话库。
pub(super) type Members = Vec<(SessionRef, PathBuf)>;

pub(super) fn managed_root(home: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    // agy 不读取应用的 ANTIGRAVITY_DATA_DIR。索引与会话目录也必须仍在同一个 CLI 数据根内。
    let data = home.join(CLI_DATA_ROOT);
    if !data.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    let root = data.canonicalize().ok()?.join("conversations");
    (roots.contains(&root) && root.symlink_metadata().is_ok_and(|meta| meta.is_dir())).then_some(root)
}

pub(super) fn policy(root: Option<&Path>, cli: Option<&Path>) -> DeletePolicy {
    if root.is_some() && cli.is_some() { DeletePolicy::Permanent } else { DeletePolicy::ReadOnly }
}

pub(super) fn valid_id(id: &str) -> bool {
    // clean 也接受 ID 前缀；只传完整 UUID，不能让 CLI 替应用猜测目标。
    id.len() == 36 && id.bytes().enumerate().all(|(i, ch)| match i {
        8 | 13 | 18 | 23 => ch == b'-',
        _ => ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch),
    })
}

fn lineage(index: &summaries::Index, sessions: &[SessionRef]) -> Lineage {
    Lineage::new(index.iter().map(|(id, summary)| Node {
        id: id.clone(),
        location: None,
        parents: summary.parent_id.iter().cloned().collect(),
        child: summary.child,
    }).chain(sessions.iter().map(|session| Node {
        id: session.session_id.clone(),
        location: None,
        parents: Vec::new(),
        child: false,
    })))
}

fn verify_sidecars(root: &Path, filename: &str) -> Result<(), String> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let path = root.join(format!("{filename}{suffix}"));
        if present(&path)? {
            verify_within_root(root, &path, TargetKind::File)?;
        }
    }
    Ok(())
}

pub(super) fn index_path(root: &Path) -> Result<PathBuf, String> {
    let path = summaries::path(root);
    let data = path.parent().ok_or("无法定位 Antigravity CLI 索引目录")?;
    if present(&path)? {
        verify_within_root(data, &path, TargetKind::File)?;
    }
    verify_sidecars(data, summaries::DATABASE)?;
    Ok(path)
}

/// 返回会话库路径。同一会话出现在多个数据目录或路径经过符号链接时拒绝。
pub(super) fn locate(root: &Path, roots: &[PathBuf], id: &str) -> Result<PathBuf, String> {
    if !valid_id(id) {
        return Err("Antigravity 删除需要完整的会话 UUID".into());
    }
    let filename = format!("{id}.db");
    let path = root.join(&filename);
    if !present(&path)? {
        return Err(format!("会话 {id} 不在 agy 管理的目录中，或文件已不存在"));
    }
    for other in roots.iter().filter(|other| other.as_path() != root) {
        if present(&other.join(&filename))? {
            return Err(format!("会话 {id} 同时出现在多个 Antigravity 目录中，无法确认删除目标"));
        }
    }
    if verify_within_root(root, &path, TargetKind::File)? != path {
        return Err("Antigravity 会话路径已变化，请刷新后重试".into());
    }
    verify_sidecars(root, &filename)?;
    Ok(path)
}

fn scope(
    root: &Path,
    roots: &[PathBuf],
    index: &summaries::Index,
    lineage: &Lineage,
    session: &SessionRef,
) -> Result<Members, String> {
    let mut members = Vec::new();
    for id in lineage.subtree(&session.session_id)? {
        let path = locate(root, roots, id)?;
        let (mut meta, _) = summary(&path)?;
        summaries::apply(&mut meta, &path, index);
        if id == session.session_id && meta.project_dir != session.project_dir {
            return Err(PROJECT_CHANGED.into());
        }
        members.push((meta.location().session_ref(), path));
    }
    Ok(members)
}

pub(super) fn delete(
    bin: &Path,
    home: &Path,
    roots: &[PathBuf],
    sessions: &[SessionRef],
    preserve: &mut dyn PreserveUsage,
    outcome: &mut Outcome<'_>,
) -> Result<(), String> {
    if sessions.is_empty() {
        return Ok(());
    }
    let root = managed_root(home, roots).ok_or("只有 agy 管理的 Antigravity CLI 会话可删除")?;
    let index = summaries::read(&index_path(&root)?)?;
    let tree = lineage(&index, sessions);
    let mut planned = Vec::new();
    for session in sessions {
        let prepared = scope(&root, roots, &index, &tree, session).and_then(|members| {
            let paths: Vec<_> = members.iter().map(|(_, path)| path.clone()).collect();
            Ok((members, preserve.save(&paths)?))
        });
        match prepared {
            Ok((members, unchanged)) => planned.push((session, members, unchanged)),
            Err(error) => outcome.fail(session, error),
        }
    }
    if planned.is_empty() {
        return Ok(());
    }

    let cli = Cli::new(bin, home)?;
    let ids = member_ids(planned.iter().map(|(_, members, _)| members));
    if cli.preview(&ids)?.ids.len() != ids.len() {
        return Err(ACTIVE_CONVERSATION.into());
    }
    // 预览后再复核关系与日志版本；任何变化都让本次预览失效，不继续执行旧名单。
    if managed_root(home, roots).as_deref() != Some(&root) {
        return Err(ROOT_CHANGED.into());
    }
    let index = summaries::read(&index_path(&root)?)?;
    let tree = lineage(&index, sessions);
    for (session, members, unchanged) in &planned {
        if scope(&root, roots, &index, &tree, session)? != *members {
            return Err("Antigravity 子会话范围已变化，请重新确认后删除".into());
        }
        unchanged()?;
    }
    cli.delete(planned.into_iter().map(|(session, members, _)| (session, members)).collect(), outcome);
    Ok(())
}

fn member_ids<'a>(scopes: impl Iterator<Item = &'a Members>) -> BTreeSet<&'a str> {
    scopes.flatten().map(|(member, _)| member.session_id.as_str()).collect()
}

fn skipped_active(stdout: &str) -> bool {
    stdout.lines().any(|line| {
        line.trim().strip_prefix("Skipped ")
            .and_then(|tail| tail.strip_suffix(" active conversation(s) currently open in another process."))
            .and_then(|count| count.parse::<usize>().ok())
            .is_some_and(|count| count > 0)
    })
}

pub(super) struct Preview {
    pub(super) ids: BTreeSet<String>,
    /// 名单中存在父子关系，删除父会话会连带删除子会话。
    pub(super) nested: bool,
}

pub(super) struct Cli<'a> {
    bin: PathBuf,
    home: &'a Path,
}

impl<'a> Cli<'a> {
    pub(super) fn new(bin: &Path, home: &'a Path) -> Result<Self, String> {
        let bin = std::path::absolute(bin).map_err(|error| format!("无法定位 agy：{error}"))?;
        Ok(Self { bin, home })
    }

    /// 核对 agy 的预览范围，缺少的会话均因仍在使用而被跳过。
    pub(super) fn preview(&self, ids: &BTreeSet<&str>) -> Result<Preview, String> {
        let stdout = self.run("--dry-run", ids)?;
        let mut matched = BTreeSet::new();
        let mut nested = false;
        for line in stdout.lines() {
            // 子会话的 ID 列带有树形前缀；只取该列，标题里的 UUID 不参与比较。
            let row = line.trim_start();
            let column = row.trim_start_matches(|ch: char| ch.is_whitespace() || "│├└─".contains(ch));
            if let Some(id) = column.split_whitespace().next().filter(|id| valid_id(id)) {
                matched.insert(id);
                nested |= column.len() != row.len();
            }
        }
        let dry_run = stdout.lines().any(|line| line.trim() == "Dry run only; no changes made.");
        // agy 可能以退出码 0 跳过使用中的会话；这不是版本不兼容，也不能视为已删除。
        let skipped = matched != *ids && matched.is_subset(ids) && skipped_active(&stdout);
        if skipped && !dry_run {
            return Err(ACTIVE_CONVERSATION.into());
        }
        if !dry_run || (matched != *ids && !skipped) {
            return Err("agy 的预览范围与待删会话不一致，请刷新列表并检查 Antigravity CLI 版本".into());
        }
        Ok(Preview { ids: matched.into_iter().map(str::to_owned).collect(), nested })
    }

    /// 删除已复核的会话，并按会话库是否仍存在记录结果。
    pub(super) fn delete(&self, planned: Vec<(&SessionRef, Members)>, outcome: &mut Outcome<'_>) {
        let ids = member_ids(planned.iter().map(|(_, members)| members));
        let error = self.run("--yes", &ids).and_then(|stdout| {
            if skipped_active(&stdout) { Err(ACTIVE_CONVERSATION.into()) } else { Ok(()) }
        }).err();
        for (session, members) in planned {
            let mut removed = Vec::new();
            let mut verify_error = None;
            for (member, path) in &members {
                match present(path) {
                    Ok(false) => removed.push(member.clone()),
                    Ok(true) => {}
                    Err(error) => verify_error = Some(error),
                }
            }
            let failure = verify_error.or_else(|| (removed.len() != members.len()).then(|| {
                error.clone().unwrap_or_else(|| "agy 未删除全部指定会话，可能仍有会话正在使用".into())
            }));
            outcome.settle(session, removed, failure);
        }
    }

    fn run(&self, flag: &str, ids: &BTreeSet<&str>) -> Result<String, String> {
        // 禁止空名单退化为清理模式；清除环境覆盖，固定到已校验的 HOME 和默认 CLI 数据根。
        if ids.is_empty() {
            return Err("没有可删除的 Antigravity 会话".into());
        }
        let output = Command::new(&self.bin)
            .args(["conversations", "clean", flag])
            .args(ids)
            .env_clear()
            .env("HOME", self.home)
            .env("PATH", std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()))
            .current_dir(self.home)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("无法运行 agy：{error}"))?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
        let detail = String::from_utf8_lossy(&output.stderr);
        let detail = detail.trim();
        if detail.is_empty() {
            Err(format!("agy conversations clean 失败（{}）", output.status))
        } else {
            Err(format!("agy conversations clean 失败：{detail}"))
        }
    }
}

#[cfg(test)]
mod tests;
