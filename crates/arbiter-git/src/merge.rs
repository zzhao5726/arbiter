//! 双向分支合并引擎、受管临时 Detached Worktree 生命周期与冲突解决原语

use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sysinfo::{Pid, System};
use uuid::Uuid;

use crate::{
    combine_output, current_branch, first_line_or, is_merging, is_working_tree_dirty,
    list_repo_remotes, ref_exists, run_git_raw, BaseBranchSyncItem, BaseBranchSyncStatus,
    branch_short_name,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeDirection {
    /// 拉入当前：所选分支 -> 当前分支（在当前仓工作树执行）
    PullIntoCurrent,
    /// 单向合入目标并推送：当前分支 -> 所选目标分支（在受管临时 Detached Worktree 执行）
    PushToTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictSide {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConflictKind {
    BothModified,  // UU
    BothAdded,     // AA
    DeletedByUs,   // DU
    DeletedByThem, // UD
    AddedByUs,     // AU
    AddedByThem,   // UA
    BothDeleted,   // DD
}

#[derive(Debug, Clone)]
pub struct ConflictFileEntry {
    pub rel_path: String,
    pub kind: ConflictKind,
    pub is_binary: bool,
    pub resolved: bool,
    /// AI 终端写入磁盘但尚未经人工确认 git add 的状态标记
    pub ai_written_pending_review: bool,
    /// 用于检测文件磁盘内容是否被 AI 或外部更新
    pub last_mtime_nanos: Option<u128>,
}

/// 临时 Detached Worktree 租约（同时持久化到 ~/.arbiter/tmp-merge-worktrees/<id>.meta.json）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeWorktreeLease {
    pub id: String,
    pub pid: u32,
    pub origin_repo_path: PathBuf,
    pub worktree_path: PathBuf,
    pub target_branch: String,
    pub remote_name: String,
    pub created_at: i64,
}

/// 一次活跃的合并会话（正向在原工作树，反向在临时 Detached Worktree）
#[derive(Debug, Clone)]
pub struct ActiveMergeSession {
    pub repo_name: String,
    pub origin_repo_path: PathBuf,
    /// 实际执行 git merge / git add / git commit 的目录（正向为原仓，反向为临时 Detached Worktree）
    pub merge_work_dir: PathBuf,
    pub direction: MergeDirection,
    pub current_branch: String,
    pub target_branch: String,
    pub remote_name: String,
    /// UI 左侧栏真实分支名与对应的 Git unmerged stage（正向=2, 反向=3）
    pub left_branch: String,
    pub left_stage: u8,
    /// UI 右侧栏真实分支名与对应的 Git unmerged stage（正向=3, 反向=2）
    pub right_branch: String,
    pub right_stage: u8,
    pub lease: Option<MergeWorktreeLease>,
    pub conflicts: Vec<ConflictFileEntry>,
}

#[derive(Debug, Clone)]
pub struct ThreeWayContents {
    pub base: Option<String>,
    pub left: Option<String>,
    pub right: Option<String>,
    pub working: String,
    pub is_binary: bool,
}

#[derive(Debug, Clone)]
pub enum MergeOutcome {
    Merged { summary: String },
    Conflicts(ActiveMergeSession),
}

/// 合前单分支安全同步结果
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PreMergeBranchSyncOutcome {
    /// 远端领先且本地可快进，已完成安全快进（ff-only）
    FastForwarded,
    /// 本地与远端已处于同一提交
    UpToDate,
    /// 本地领先远端（无须快进，未分叉）
    AheadOfRemote,
    /// 无对应远端分支或未配置远程仓库，已跳过
    SkippedNoRemote,
    /// 当前处于游离 HEAD 或未提交初始分支，已跳过
    SkippedDetached,
    /// 工作树存在未提交改动，已跳过自动快进
    SkippedDirty,
    /// 目标本地分支正被其他 worktree 检出，已跳过本地引用更新
    SkippedCheckedOutElsewhere,
}

/// 合并前双分支安全更新报告
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreMergeSyncReport {
    pub current_branch: String,
    pub current_outcome: PreMergeBranchSyncOutcome,
    pub target_branch: String,
    pub target_outcome: PreMergeBranchSyncOutcome,
}

fn tmp_merge_worktrees_dir() -> PathBuf {
    arbiter_workspace::arbiter_home().join("tmp-merge-worktrees")
}

fn sanitize_repo_name(repo_name: &str) -> String {
    let cleaned: String = repo_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "repo".to_string()
    } else {
        trimmed.to_string()
    }
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn file_mtime_nanos(path: &Path) -> Option<u128> {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
}

fn lease_meta_path(lease: &MergeWorktreeLease) -> PathBuf {
    let dir = lease
        .worktree_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(tmp_merge_worktrees_dir);
    dir.join(format!("{}.meta.json", lease.id))
}

/// 销毁受管临时 Detached Worktree 租约并清理对应目录与元数据文件
pub fn cleanup_merge_lease(lease: &MergeWorktreeLease) -> Result<()> {
    let mut removed = false;
    if lease.origin_repo_path.exists() {
        let wt_arg = fs::canonicalize(&lease.worktree_path)
            .unwrap_or_else(|_| lease.worktree_path.clone());
        let wt_str = wt_arg.to_string_lossy();
        if let Ok(out) = run_git_raw(
            &lease.origin_repo_path,
            &["worktree", "remove", "--force", "--force", wt_str.as_ref()],
        ) && out.status.success()
        {
            removed = true;
        }
    }

    if !removed || lease.worktree_path.exists() {
        if lease.worktree_path.exists() {
            fs::remove_dir_all(&lease.worktree_path).with_context(|| {
                format!("删除临时合并工作树失败: {}", lease.worktree_path.display())
            })?;
        }
        if lease.origin_repo_path.exists() {
            let _ = run_git_raw(&lease.origin_repo_path, &["worktree", "prune"]);
        }
    }

    let meta_path = lease_meta_path(lease);
    if meta_path.exists() {
        fs::remove_file(&meta_path)
            .with_context(|| format!("删除租约元数据失败: {}", meta_path.display()))?;
    }
    Ok(())
}

/// 扫描 ~/.arbiter/tmp-merge-worktrees/*.meta.json 并回收已退出进程的孤儿临时 Worktree
pub fn cleanup_orphan_merge_worktrees() -> usize {
    cleanup_orphan_merge_worktrees_in(&tmp_merge_worktrees_dir())
}

fn cleanup_orphan_merge_worktrees_in(tmp_root: &Path) -> usize {
    if !tmp_root.exists() {
        return 0;
    }
    let Ok(entries) = fs::read_dir(tmp_root) else {
        return 0;
    };

    let mut meta_files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".meta.json"))
        {
            meta_files.push(path);
        }
    }
    if meta_files.is_empty() {
        return 0;
    }

    let Ok(sys) = System::new_all() else {
        return 0;
    };

    let mut cleaned = 0usize;
    for meta_path in meta_files {
        let Ok(raw) = fs::read_to_string(&meta_path) else {
            continue;
        };
        let Ok(lease) = serde_json::from_str::<MergeWorktreeLease>(&raw) else {
            continue;
        };
        let alive = sys.process(Pid::from_u32(lease.pid)).is_some();
        if !alive && cleanup_merge_lease(&lease).is_ok() {
            cleaned += 1;
        }
    }
    cleaned
}

fn parse_conflict_kind(xy: &str) -> Option<ConflictKind> {
    match xy {
        "UU" => Some(ConflictKind::BothModified),
        "AA" => Some(ConflictKind::BothAdded),
        "DU" => Some(ConflictKind::DeletedByUs),
        "UD" => Some(ConflictKind::DeletedByThem),
        "AU" => Some(ConflictKind::AddedByUs),
        "UA" => Some(ConflictKind::AddedByThem),
        "DD" => Some(ConflictKind::BothDeleted),
        _ => None,
    }
}

fn list_unmerged_entries(repo_dir: &Path) -> Result<Vec<(String, ConflictKind)>> {
    let out = run_git_raw(repo_dir, &["status", "--porcelain=v1", "-z", "-uall"])
        .with_context(|| format!("读取 Git 冲突状态失败: {}", repo_dir.display()))?;
    if !out.status.success() {
        bail!("读取 Git 冲突状态失败: {}", combine_output(&out));
    }

    let mut unmerged = Vec::new();
    let mut entries = out.stdout.split(|&b| b == 0);
    while let Some(entry) = entries.next() {
        if entry.len() < 4 {
            continue;
        }
        let xy = std::str::from_utf8(&entry[..2]).unwrap_or("  ");
        let rel_path = String::from_utf8_lossy(&entry[3..]).to_string();
        if xy.starts_with('R') || xy.starts_with('C') {
            let _ = entries.next();
        }
        if let Some(kind) = parse_conflict_kind(xy) {
            unmerged.push((rel_path, kind));
        }
    }
    Ok(unmerged)
}

fn git_show_bytes(repo_dir: &Path, spec: &str) -> Option<Vec<u8>> {
    let out = run_git_raw(repo_dir, &["show", spec]).ok()?;
    if !out.status.success() {
        return None;
    }
    Some(out.stdout)
}

fn git_cat_blob(repo_dir: &Path, oid: &str) -> Result<Vec<u8>> {
    let out = run_git_raw(repo_dir, &["cat-file", "blob", oid])
        .with_context(|| format!("读取 Git blob 失败: {oid}"))?;
    if !out.status.success() {
        bail!("读取 Git blob {oid} 失败: {}", combine_output(&out));
    }
    Ok(out.stdout)
}

fn has_conflict_markers(text: &str) -> bool {
    text.lines().any(|line| {
        line.starts_with("<<<<<<< ")
            || line == "<<<<<<<"
            || line == "======="
            || line.starts_with(">>>>>>> ")
            || line == ">>>>>>>"
            || line.starts_with("||||||| ")
            || line == "|||||||"
    })
}

fn detect_binary_conflict(repo_dir: &Path, rel_path: &str) -> bool {
    let abs = repo_dir.join(rel_path);
    if abs.is_file()
        && let Ok(bytes) = fs::read(&abs)
        && bytes.contains(&0)
    {
        return true;
    }
    for stage in [1u8, 2, 3] {
        let spec = format!(":{stage}:{rel_path}");
        if let Some(bytes) = git_show_bytes(repo_dir, &spec)
            && bytes.contains(&0)
        {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BranchRelation {
    UpToDate,
    FastForwardable,
    LocalAhead,
}

fn rev_parse_oid(repo_dir: &Path, rev: &str) -> Option<String> {
    let out = run_git_raw(repo_dir, &["rev-parse", "--verify", "--quiet", rev]).ok()?;
    if !out.status.success() {
        return None;
    }
    let oid = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if oid.is_empty() { None } else { Some(oid) }
}

fn is_ancestor(repo_dir: &Path, ancestor: &str, descendant: &str) -> Result<bool> {
    let out = run_git_raw(repo_dir, &["merge-base", "--is-ancestor", ancestor, descendant])
        .with_context(|| format!("执行 git merge-base --is-ancestor 失败: {}", repo_dir.display()))?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!(
            "检查提交祖先关系失败 ({ancestor} -> {descendant}): {}",
            combine_output(&out)
        ),
    }
}

fn classify_branch_relation(
    repo_dir: &Path,
    local_oid: &str,
    remote_oid: &str,
    branch_label: &str,
    remote_label: &str,
) -> Result<BranchRelation> {
    if local_oid == remote_oid {
        return Ok(BranchRelation::UpToDate);
    }
    if is_ancestor(repo_dir, local_oid, remote_oid)? {
        return Ok(BranchRelation::FastForwardable);
    }
    if is_ancestor(repo_dir, remote_oid, local_oid)? {
        return Ok(BranchRelation::LocalAhead);
    }
    bail!(
        "{branch_label} 与远端 {remote_label} 历史已分叉（双方存在未合并提交），请先手动处理后再合并，已阻止静默覆盖"
    );
}

fn fetch_remote_branch_if_exists(
    repo_dir: &Path,
    remote: &str,
    branch: &str,
) -> Result<Option<String>> {
    let ref_pattern = format!("refs/heads/{branch}");
    let probe = run_git_raw(
        repo_dir,
        &["ls-remote", "--exit-code", "--heads", remote, &ref_pattern],
    )
    .with_context(|| format!("探测远端分支 {remote}/{branch} 失败"))?;

    match probe.status.code() {
        Some(0) => {}
        Some(2) => return Ok(None),
        _ => bail!(
            "探测远端分支 {remote}/{branch} 失败: {}",
            combine_output(&probe)
        ),
    }

    let fetch_out = run_git_raw(repo_dir, &["fetch", remote, branch])
        .with_context(|| format!("执行 git fetch {remote} {branch} 失败"))?;
    if !fetch_out.status.success() {
        bail!(
            "拉取远端分支 {remote}/{branch} 失败: {}",
            combine_output(&fetch_out)
        );
    }

    let remote_ref = format!("refs/remotes/{remote}/{branch}");
    let oid = rev_parse_oid(repo_dir, "FETCH_HEAD")
        .or_else(|| rev_parse_oid(repo_dir, &remote_ref))
        .with_context(|| format!("解析远端分支 {remote}/{branch} 提交失败"))?;
    Ok(Some(oid))
}

fn resolve_current_upstream(
    repo_dir: &Path,
    cur_branch: &str,
    remotes: &[String],
    remote_hint: Option<&str>,
) -> Option<(String, String)> {
    if let Ok(out) = run_git_raw(
        repo_dir,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    ) && out.status.success()
    {
        let upstream = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !upstream.is_empty() {
            let cfg_remote = run_git_raw(
                repo_dir,
                &["config", "--get", &format!("branch.{cur_branch}.remote")],
            )
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty());

            if let Some(remote) = cfg_remote {
                if remote == "." {
                    return None;
                }
                if remotes.iter().any(|r| r == &remote) {
                    let branch_part = upstream
                        .strip_prefix(&format!("{remote}/"))
                        .unwrap_or(&upstream)
                        .to_string();
                    return Some((remote, branch_part));
                }
            }

            if let Some(remote) = remotes
                .iter()
                .filter(|r| upstream.starts_with(&format!("{r}/")))
                .max_by_key(|r| r.len())
            {
                let branch_part = upstream
                    .strip_prefix(&format!("{remote}/"))
                    .unwrap_or(&upstream)
                    .to_string();
                return Some((remote.clone(), branch_part));
            }
        }
    }

    let fallback_remote = remote_hint
        .map(str::trim)
        .filter(|s| !s.is_empty() && remotes.iter().any(|r| r == s))
        .map(ToString::to_string)
        .or_else(|| remotes.iter().find(|r| r.as_str() == "origin").cloned())?;

    Some((fallback_remote, cur_branch.to_string()))
}

fn resolve_target_remote_and_branch(
    remotes: &[String],
    remote_hint: Option<&str>,
    target_branch: &str,
) -> (Option<String>, String) {
    let trimmed = target_branch.trim();
    if let Some(remote) = remotes
        .iter()
        .filter(|r| trimmed.starts_with(&format!("{r}/")))
        .max_by_key(|r| r.len())
    {
        let bare = trimmed
            .strip_prefix(&format!("{remote}/"))
            .unwrap_or(trimmed)
            .to_string();
        return (Some(remote.clone()), bare);
    }

    let hint = remote_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    if let Some(h) = &hint
        && let Some(bare) = trimmed.strip_prefix(&format!("{h}/"))
    {
        let matched = remotes.iter().any(|r| r == h).then(|| h.clone());
        return (matched, bare.to_string());
    }

    let resolved_remote = hint
        .filter(|h| remotes.iter().any(|r| r == h))
        .or_else(|| remotes.iter().find(|r| r.as_str() == "origin").cloned());
    (resolved_remote, trimmed.to_string())
}

fn sync_current_branch_before_merge(
    repo_dir: &Path,
    remotes: &[String],
    remote_hint: Option<&str>,
) -> Result<(String, PreMergeBranchSyncOutcome)> {
    let cur = current_branch(repo_dir);
    let Some(local_oid) = rev_parse_oid(repo_dir, "HEAD") else {
        return Ok((cur, PreMergeBranchSyncOutcome::SkippedDetached));
    };
    if cur.is_empty() || cur == "HEAD" {
        return Ok((cur, PreMergeBranchSyncOutcome::SkippedDetached));
    }

    let Some((remote, remote_branch)) =
        resolve_current_upstream(repo_dir, &cur, remotes, remote_hint)
    else {
        return Ok((cur, PreMergeBranchSyncOutcome::SkippedNoRemote));
    };

    let Some(remote_oid) = fetch_remote_branch_if_exists(repo_dir, &remote, &remote_branch)?
    else {
        return Ok((cur, PreMergeBranchSyncOutcome::SkippedNoRemote));
    };

    match classify_branch_relation(
        repo_dir,
        &local_oid,
        &remote_oid,
        &format!("当前分支 {cur}"),
        &format!("{remote}/{remote_branch}"),
    )? {
        BranchRelation::UpToDate => Ok((cur, PreMergeBranchSyncOutcome::UpToDate)),
        BranchRelation::LocalAhead => Ok((cur, PreMergeBranchSyncOutcome::AheadOfRemote)),
        BranchRelation::FastForwardable => {
            if is_working_tree_dirty(repo_dir)? {
                return Ok((cur, PreMergeBranchSyncOutcome::SkippedDirty));
            }
            let remote_ref = format!("refs/remotes/{remote}/{remote_branch}");
            let ff_target = if ref_exists(repo_dir, &remote_ref) {
                remote_ref.as_str()
            } else {
                remote_oid.as_str()
            };
            let ff_out = run_git_raw(repo_dir, &["merge", "--ff-only", ff_target])
                .with_context(|| format!("执行 git merge --ff-only {ff_target} 失败"))?;
            if !ff_out.status.success() {
                bail!(
                    "快进更新当前分支 {cur} 失败: {}",
                    combine_output(&ff_out)
                );
            }
            Ok((cur, PreMergeBranchSyncOutcome::FastForwarded))
        }
    }
}

fn sync_target_branch_before_merge(
    origin_dir: &Path,
    remotes: &[String],
    remote_hint: Option<&str>,
    target_branch: &str,
) -> Result<(String, PreMergeBranchSyncOutcome)> {
    let (remote_opt, bare_target) =
        resolve_target_remote_and_branch(remotes, remote_hint, target_branch);
    if bare_target.is_empty() {
        bail!("目标分支不能为空");
    }

    let Some(remote) = remote_opt else {
        return Ok((bare_target, PreMergeBranchSyncOutcome::SkippedNoRemote));
    };

    let Some(remote_oid) = fetch_remote_branch_if_exists(origin_dir, &remote, &bare_target)?
    else {
        return Ok((bare_target, PreMergeBranchSyncOutcome::SkippedNoRemote));
    };

    let local_ref = format!("refs/heads/{bare_target}");
    if !ref_exists(origin_dir, &local_ref) {
        return Ok((bare_target, PreMergeBranchSyncOutcome::UpToDate));
    }

    let Some(local_oid) = rev_parse_oid(origin_dir, &local_ref) else {
        return Ok((bare_target, PreMergeBranchSyncOutcome::UpToDate));
    };
    if local_oid == remote_oid {
        return Ok((bare_target, PreMergeBranchSyncOutcome::UpToDate));
    }
    if is_branch_checked_out_in_any_worktree(origin_dir, &bare_target) {
        return Ok((
            bare_target,
            PreMergeBranchSyncOutcome::SkippedCheckedOutElsewhere,
        ));
    }

    match classify_branch_relation(
        origin_dir,
        &local_oid,
        &remote_oid,
        &format!("目标分支 {bare_target}"),
        &format!("{remote}/{bare_target}"),
    )? {
        BranchRelation::UpToDate => Ok((bare_target, PreMergeBranchSyncOutcome::UpToDate)),
        BranchRelation::LocalAhead => Ok((bare_target, PreMergeBranchSyncOutcome::AheadOfRemote)),
        BranchRelation::FastForwardable => {
            let spec = format!("{remote_oid}:refs/heads/{bare_target}");
            let ff_out = run_git_raw(origin_dir, &["fetch", ".", &spec])
                .with_context(|| format!("安全快进本地分支 {bare_target} 失败"))?;
            if !ff_out.status.success() {
                bail!(
                    "安全快进本地分支 {bare_target} 失败: {}",
                    combine_output(&ff_out)
                );
            }
            Ok((bare_target, PreMergeBranchSyncOutcome::FastForwarded))
        }
    }
}

/// 合并前双分支安全更新：分别探测当前分支上游与目标/来源远端分支，可快进则 ff-only 更新，无远端跳过，历史分叉明确报错
pub fn sync_branches_before_merge(
    repo_dir: &Path,
    origin_repo_path: &Path,
    remote_hint: Option<&str>,
    target_branch: &str,
) -> Result<PreMergeSyncReport> {
    let origin_dir = if origin_repo_path.as_os_str().is_empty() || !origin_repo_path.exists() {
        repo_dir
    } else {
        origin_repo_path
    };
    let remotes = list_repo_remotes(repo_dir).unwrap_or_default();

    let (current_branch, current_outcome) =
        sync_current_branch_before_merge(repo_dir, &remotes, remote_hint)?;
    let (target_branch, target_outcome) =
        sync_target_branch_before_merge(origin_dir, &remotes, remote_hint, target_branch)?;

    Ok(PreMergeSyncReport {
        current_branch,
        current_outcome,
        target_branch,
        target_outcome,
    })
}

/// 正向合并：将所选分支拉入并合并到当前分支
pub fn start_pull_into_current(
    repo_name: &str,
    repo_dir: &Path,
    origin_repo_path: &Path,
    source_ref: &str,
    remote_hint: Option<&str>,
) -> Result<MergeOutcome> {
    let src = source_ref.trim();
    if src.is_empty() {
        bail!("来源分支不能为空");
    }

    let remotes = list_repo_remotes(repo_dir).unwrap_or_default();
    let detected_remote = remote_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            remotes
                .iter()
                .filter(|r| src.starts_with(&format!("{r}/")))
                .max_by_key(|r| r.len())
                .cloned()
        });

    let _sync_report = sync_branches_before_merge(repo_dir, origin_repo_path, remote_hint, src)?;

    if let Some(remote) = &detected_remote
        && remotes.iter().any(|r| r == remote)
        && let Some(branch_part) = src.strip_prefix(&format!("{remote}/"))
    {
        let remote_ref = format!("refs/remotes/{remote}/{branch_part}");
        if !ref_exists(repo_dir, &remote_ref) {
            let fetch_out = run_git_raw(repo_dir, &["fetch", remote, branch_part])
                .with_context(|| format!("执行 git fetch {remote} 失败"))?;
            if !fetch_out.status.success() {
                bail!(
                    "拉取远端 {remote} 分支 {src} 失败: {}",
                    combine_output(&fetch_out)
                );
            }
        }
    }

    let cur_branch = current_branch(repo_dir);
    let merge_msg = format!("chore(合并): 合并 {src} 至 {cur_branch}");
    let merge_out = run_git_raw(repo_dir, &["merge", "--no-edit", "-m", &merge_msg, src])
        .with_context(|| format!("执行 git merge {src} 失败"))?;
    let raw = combine_output(&merge_out);

    if merge_out.status.success() {
        return Ok(MergeOutcome::Merged {
            summary: first_line_or(&raw, &format!("已将 {src} 合并到 {cur_branch}")),
        });
    }

    let unmerged = list_unmerged_entries(repo_dir)?;
    if !unmerged.is_empty() || is_merging(repo_dir) {
        let mut session = ActiveMergeSession {
            repo_name: repo_name.to_string(),
            origin_repo_path: origin_repo_path.to_path_buf(),
            merge_work_dir: repo_dir.to_path_buf(),
            direction: MergeDirection::PullIntoCurrent,
            current_branch: cur_branch.clone(),
            target_branch: src.to_string(),
            remote_name: detected_remote.unwrap_or_default(),
            left_branch: cur_branch,
            left_stage: 2,
            right_branch: src.to_string(),
            right_stage: 3,
            lease: None,
            conflicts: Vec::new(),
        };
        refresh_conflict_entries(&mut session)?;
        return Ok(MergeOutcome::Conflicts(session));
    }

    bail!("合并 {src} 失败: {raw}");
}

/// 反向合并：在受管临时 Detached Worktree 中以目标分支为基座合并当前分支 HEAD 并推送
pub fn start_push_to_target(
    repo_name: &str,
    current_wt_dir: &Path,
    origin_repo_path: &Path,
    remote_name: &str,
    target_branch: &str,
) -> Result<MergeOutcome> {
    start_push_to_target_in(
        repo_name,
        current_wt_dir,
        origin_repo_path,
        remote_name,
        target_branch,
        &tmp_merge_worktrees_dir(),
    )
}

fn start_push_to_target_in(
    repo_name: &str,
    current_wt_dir: &Path,
    origin_repo_path: &Path,
    remote_name: &str,
    target_branch: &str,
    tmp_root: &Path,
) -> Result<MergeOutcome> {
    let remote = remote_name.trim();
    if remote.is_empty() {
        bail!("remote 名称不能为空");
    }
    let bare_target = target_branch
        .trim()
        .strip_prefix(&format!("{remote}/"))
        .unwrap_or(target_branch.trim());
    if bare_target.is_empty() {
        bail!("目标分支不能为空");
    }

    let _sync_report =
        sync_branches_before_merge(current_wt_dir, origin_repo_path, Some(remote), bare_target)?;

    let cur_branch = current_branch(current_wt_dir);
    let head_out = run_git_raw(current_wt_dir, &["rev-parse", "HEAD"])
        .with_context(|| format!("读取当前 HEAD 失败: {}", current_wt_dir.display()))?;
    if !head_out.status.success() {
        bail!("读取当前分支 HEAD 提交失败: {}", combine_output(&head_out));
    }
    let current_head_oid = String::from_utf8_lossy(&head_out.stdout).trim().to_string();

    let remote_ref = format!("refs/remotes/{remote}/{bare_target}");
    let local_ref = format!("refs/heads/{bare_target}");
    let fetch_out = run_git_raw(origin_repo_path, &["fetch", remote, bare_target])
        .with_context(|| format!("执行 git fetch {remote} {bare_target} 失败"))?;
    let fetch_err = if fetch_out.status.success() {
        None
    } else {
        Some(combine_output(&fetch_out))
    };

    let base_ref = if fetch_err.is_none() && ref_exists(origin_repo_path, &remote_ref) {
        remote_ref.clone()
    } else if fetch_err.is_some()
        && !ref_exists(origin_repo_path, &remote_ref)
        && ref_exists(origin_repo_path, &local_ref)
    {
        local_ref.clone()
    } else if let Some(err) = fetch_err {
        bail!("拉取目标分支 {remote}/{bare_target} 失败: {err}");
    } else if ref_exists(origin_repo_path, &local_ref) {
        local_ref.clone()
    } else {
        bail!("未找到目标分支 {remote}/{bare_target} 或本地分支 {bare_target}");
    };

    let base_oid_out = run_git_raw(origin_repo_path, &["rev-parse", "--verify", &base_ref])
        .with_context(|| format!("解析基准引用 {base_ref} 失败"))?;
    if !base_oid_out.status.success() {
        bail!(
            "解析基准引用 {base_ref} 失败: {}",
            combine_output(&base_oid_out)
        );
    }
    let base_oid = String::from_utf8_lossy(&base_oid_out.stdout)
        .trim()
        .to_string();

    fs::create_dir_all(tmp_root)
        .with_context(|| format!("创建临时合并目录失败: {}", tmp_root.display()))?;

    let safe_repo = sanitize_repo_name(repo_name);
    let pid = std::process::id();
    let uuid_full = Uuid::new_v4().simple().to_string();
    let id = format!("{safe_repo}-{pid}-{}", &uuid_full[..8]);
    let worktree_path = tmp_root.join(&id);
    let lease = MergeWorktreeLease {
        id: id.clone(),
        pid,
        origin_repo_path: origin_repo_path.to_path_buf(),
        worktree_path: worktree_path.clone(),
        target_branch: bare_target.to_string(),
        remote_name: remote.to_string(),
        created_at: now_unix_secs(),
    };
    let meta_path = tmp_root.join(format!("{id}.meta.json"));
    let meta_json =
        serde_json::to_string_pretty(&lease).context("序列化 MergeWorktreeLease 失败")?;
    fs::write(&meta_path, meta_json)
        .with_context(|| format!("写入临时合并租约失败: {}", meta_path.display()))?;

    let wt_str = worktree_path.to_string_lossy().to_string();
    let add_out = run_git_raw(
        origin_repo_path,
        &["worktree", "add", "--detach", &wt_str, &base_oid],
    );
    match add_out {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            let _ = cleanup_merge_lease(&lease);
            bail!("创建临时 Detached Worktree 失败: {}", combine_output(&out));
        }
        Err(e) => {
            let _ = cleanup_merge_lease(&lease);
            bail!("执行 git worktree add 失败: {e}");
        }
    }

    let merge_msg = format!("chore(合并): 合并 {cur_branch} 至 {bare_target}");
    let merge_out = match run_git_raw(
        &worktree_path,
        &["merge", "--no-edit", "-m", &merge_msg, &current_head_oid],
    ) {
        Ok(out) => out,
        Err(e) => {
            let _ = cleanup_merge_lease(&lease);
            bail!("在临时 Worktree 执行 git merge 失败: {e}");
        }
    };
    let merge_raw = combine_output(&merge_out);

    if merge_out.status.success() {
        let refspec = format!("HEAD:refs/heads/{bare_target}");
        let push_out = run_git_raw(&worktree_path, &["push", remote, &refspec]);
        match push_out {
            Ok(out) if out.status.success() => {}
            Ok(out) => {
                let err_msg = combine_output(&out);
                let _ = cleanup_merge_lease(&lease);
                bail!("推送到 {remote}/{bare_target} 失败: {err_msg}");
            }
            Err(e) => {
                let _ = cleanup_merge_lease(&lease);
                bail!("执行 git push 失败: {e}");
            }
        }

        let merged_oid = rev_parse_head(&worktree_path).unwrap_or(current_head_oid);
        let sync_note =
            sync_local_target_after_push(origin_repo_path, remote, bare_target, &merged_oid);
        cleanup_merge_lease(&lease)?;

        let base_summary = first_line_or(
            &merge_raw,
            &format!("已将 {cur_branch} 合入并推送到 {remote}/{bare_target}"),
        );
        let summary = match sync_note {
            Some(note) => format!("{base_summary}（{note}）"),
            None => base_summary,
        };
        return Ok(MergeOutcome::Merged { summary });
    }

    let unmerged = list_unmerged_entries(&worktree_path).unwrap_or_default();
    if !unmerged.is_empty() || is_merging(&worktree_path) {
        let mut session = ActiveMergeSession {
            repo_name: repo_name.to_string(),
            origin_repo_path: origin_repo_path.to_path_buf(),
            merge_work_dir: worktree_path,
            direction: MergeDirection::PushToTarget,
            current_branch: cur_branch.clone(),
            target_branch: bare_target.to_string(),
            remote_name: remote.to_string(),
            left_branch: cur_branch,
            left_stage: 3,
            right_branch: bare_target.to_string(),
            right_stage: 2,
            lease: Some(lease),
            conflicts: Vec::new(),
        };
        refresh_conflict_entries(&mut session)?;
        return Ok(MergeOutcome::Conflicts(session));
    }

    let _ = cleanup_merge_lease(&lease);
    bail!("在临时 Worktree 合并失败: {merge_raw}");
}

fn rev_parse_head(repo_dir: &Path) -> Option<String> {
    let out = run_git_raw(repo_dir, &["rev-parse", "HEAD"]).ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn is_branch_checked_out_in_any_worktree(origin_repo_path: &Path, branch: &str) -> bool {
    let Ok(out) = run_git_raw(origin_repo_path, &["worktree", "list", "--porcelain"]) else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let expected = format!("branch refs/heads/{branch}");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .any(|line| line.trim() == expected)
}

fn sync_local_target_after_push(
    origin_repo_path: &Path,
    remote_name: &str,
    target_branch: &str,
    merged_oid: &str,
) -> Option<String> {
    if is_branch_checked_out_in_any_worktree(origin_repo_path, target_branch) {
        let _ = run_git_raw(origin_repo_path, &["fetch", remote_name, target_branch]);
        return Some("远端已推送，主仓工作目录未受干扰".to_string());
    }

    let spec = format!("{merged_oid}:refs/heads/{target_branch}");
    let ff_out = run_git_raw(origin_repo_path, &["fetch", ".", &spec]);
    let _ = run_git_raw(origin_repo_path, &["fetch", remote_name, target_branch]);
    match ff_out {
        Ok(out) if out.status.success() => None,
        _ => Some("远端已推送，本地分支未能快进已跳过".to_string()),
    }
}

/// 刷新会话中的冲突文件列表，保留已解决态并识别外部/AI 写盘待复核状态
pub fn refresh_conflict_entries(session: &mut ActiveMergeSession) -> Result<()> {
    let unmerged = list_unmerged_entries(&session.merge_work_dir)?;
    let mut unmerged_map: HashMap<String, ConflictKind> = HashMap::with_capacity(unmerged.len());
    for (path, kind) in unmerged {
        unmerged_map.insert(path, kind);
    }

    let mut tracked_paths = HashMap::with_capacity(session.conflicts.len());
    for entry in &mut session.conflicts {
        tracked_paths.insert(entry.rel_path.clone(), ());
        let abs_path = session.merge_work_dir.join(&entry.rel_path);
        let cur_mtime = file_mtime_nanos(&abs_path);

        if let Some(&kind) = unmerged_map.get(&entry.rel_path) {
            entry.kind = kind;
            entry.resolved = false;
            if cur_mtime != entry.last_mtime_nanos {
                if !entry.is_binary && abs_path.is_file() {
                    if let Ok(bytes) = fs::read(&abs_path) {
                        if bytes.contains(&0) {
                            entry.is_binary = true;
                            entry.ai_written_pending_review = false;
                        } else {
                            let text = String::from_utf8_lossy(&bytes);
                            entry.ai_written_pending_review = !has_conflict_markers(&text);
                        }
                    }
                } else {
                    entry.ai_written_pending_review = false;
                }
                entry.last_mtime_nanos = cur_mtime;
            }
        } else {
            entry.resolved = true;
            entry.ai_written_pending_review = false;
            entry.last_mtime_nanos = cur_mtime;
        }
    }

    for (rel_path, kind) in unmerged_map {
        if tracked_paths.contains_key(&rel_path) {
            continue;
        }
        let abs_path = session.merge_work_dir.join(&rel_path);
        let is_binary = detect_binary_conflict(&session.merge_work_dir, &rel_path);
        let last_mtime_nanos = file_mtime_nanos(&abs_path);
        session.conflicts.push(ConflictFileEntry {
            rel_path,
            kind,
            is_binary,
            resolved: false,
            ai_written_pending_review: false,
            last_mtime_nanos,
        });
    }

    session
        .conflicts
        .sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(())
}

/// 读取指定冲突文件的三路内容（Base / Left / Right / Working）
pub fn read_three_way_contents(
    session: &ActiveMergeSession,
    rel_path: &str,
) -> Result<ThreeWayContents> {
    let base_bytes = read_stage_or_commit_bytes(session, 1, rel_path);
    let left_bytes = read_stage_or_commit_bytes(session, session.left_stage, rel_path);
    let right_bytes = read_stage_or_commit_bytes(session, session.right_stage, rel_path);

    let abs_working = session.merge_work_dir.join(rel_path);
    let working_bytes = if abs_working.is_file() {
        Some(
            fs::read(&abs_working)
                .with_context(|| format!("读取工作区文件失败: {}", abs_working.display()))?,
        )
    } else {
        None
    };

    let is_binary = [&base_bytes, &left_bytes, &right_bytes, &working_bytes]
        .into_iter()
        .flatten()
        .any(|b| b.contains(&0));

    let decode_opt = |opt: Option<Vec<u8>>| -> Option<String> {
        opt.map(|b| {
            if is_binary || b.contains(&0) {
                "<binary>".to_string()
            } else {
                String::from_utf8_lossy(&b).into_owned()
            }
        })
    };

    let working = working_bytes
        .map(|b| {
            if is_binary || b.contains(&0) {
                "<binary>".to_string()
            } else {
                String::from_utf8_lossy(&b).into_owned()
            }
        })
        .unwrap_or_default();

    Ok(ThreeWayContents {
        base: decode_opt(base_bytes),
        left: decode_opt(left_bytes),
        right: decode_opt(right_bytes),
        working,
        is_binary,
    })
}

fn find_unmerged_stage_oid(repo_dir: &Path, rel_path: &str, stage: u8) -> Result<Option<(bool, String)>> {
    let out = run_git_raw(repo_dir, &["ls-files", "-u", "-z", "--", rel_path])
        .with_context(|| format!("查询冲突 stage 失败: {rel_path}"))?;
    if !out.status.success() {
        bail!("查询冲突 stage 失败: {}", combine_output(&out));
    }

    let mut has_any_unmerged = false;
    for record in out.stdout.split(|&b| b == 0) {
        if record.is_empty() {
            continue;
        }
        has_any_unmerged = true;
        let line = String::from_utf8_lossy(record);
        let Some((meta, _path)) = line.split_once('\t') else {
            continue;
        };
        let mut parts = meta.split_whitespace();
        let _mode = parts.next();
        let Some(oid) = parts.next() else {
            continue;
        };
        let Some(stg) = parts.next().and_then(|s| s.parse::<u8>().ok()) else {
            continue;
        };
        if stg == stage {
            return Ok(Some((true, oid.to_string())));
        }
    }

    if has_any_unmerged {
        Ok(Some((false, String::new())))
    } else {
        Ok(None)
    }
}

fn read_stage_or_commit_bytes(
    session: &ActiveMergeSession,
    stage: u8,
    rel_path: &str,
) -> Option<Vec<u8>> {
    if let Some(bytes) = git_show_bytes(&session.merge_work_dir, &format!(":{stage}:{rel_path}")) {
        return Some(bytes);
    }
    match stage {
        2 => git_show_bytes(&session.merge_work_dir, &format!("HEAD:{rel_path}")),
        3 => git_show_bytes(&session.merge_work_dir, &format!("MERGE_HEAD:{rel_path}")),
        _ => None,
    }
}

/// 按方向安全映射的左侧或右侧直接解决冲突（写入对应 blob 并 git add，删除侧则 git rm -f）
pub fn resolve_conflict_use_side(
    session: &mut ActiveMergeSession,
    rel_path: &str,
    side: ConflictSide,
) -> Result<()> {
    let stage = match side {
        ConflictSide::Left => session.left_stage,
        ConflictSide::Right => session.right_stage,
    };

    let blob_bytes = match find_unmerged_stage_oid(&session.merge_work_dir, rel_path, stage)? {
        Some((true, oid)) => Some(git_cat_blob(&session.merge_work_dir, &oid)?),
        Some((false, _)) => None,
        None => read_stage_or_commit_bytes(session, stage, rel_path),
    };

    let abs_path = session.merge_work_dir.join(rel_path);
    match blob_bytes {
        Some(bytes) => {
            if let Some(parent) = abs_path.parent() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("创建父目录失败: {}", parent.display()))?;
            }
            fs::write(&abs_path, &bytes)
                .with_context(|| format!("写入文件失败: {}", abs_path.display()))?;
            let add_out = run_git_raw(&session.merge_work_dir, &["add", "--", rel_path])
                .with_context(|| format!("执行 git add 失败: {rel_path}"))?;
            if !add_out.status.success() {
                bail!("暂存解决文件 {rel_path} 失败: {}", combine_output(&add_out));
            }
        }
        None => {
            let rm_out = run_git_raw(
                &session.merge_work_dir,
                &["rm", "-f", "--ignore-unmatch", "--", rel_path],
            )
            .with_context(|| format!("执行 git rm -f 失败: {rel_path}"))?;
            if !rm_out.status.success() {
                bail!("删除冲突文件 {rel_path} 失败: {}", combine_output(&rm_out));
            }
            if abs_path.exists() {
                let _ = fs::remove_file(&abs_path);
            }
        }
    }

    mark_entry_resolved(session, rel_path);
    Ok(())
}

/// 将人工/三栏编辑器产出的结果文本写入磁盘并执行 git add
pub fn write_and_stage_resolved_file(
    session: &mut ActiveMergeSession,
    rel_path: &str,
    content: &str,
) -> Result<()> {
    let abs_path = session.merge_work_dir.join(rel_path);
    if let Some(parent) = abs_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("创建父目录失败: {}", parent.display()))?;
    }
    fs::write(&abs_path, content)
        .with_context(|| format!("写入解决结果失败: {}", abs_path.display()))?;

    let add_out = run_git_raw(&session.merge_work_dir, &["add", "--", rel_path])
        .with_context(|| format!("执行 git add 失败: {rel_path}"))?;
    if !add_out.status.success() {
        bail!("暂存文件 {rel_path} 失败: {}", combine_output(&add_out));
    }

    mark_entry_resolved(session, rel_path);
    Ok(())
}

/// 将工作目录中已修改（如 AI 写入复核通过）的文件暂存（存在则 git add，不存在则 git rm -f）
pub fn stage_working_file(session: &mut ActiveMergeSession, rel_path: &str) -> Result<()> {
    let abs_path = session.merge_work_dir.join(rel_path);
    if fs::symlink_metadata(&abs_path).is_ok() {
        let out = run_git_raw(&session.merge_work_dir, &["add", "--", rel_path])
            .with_context(|| format!("执行 git add 失败: {rel_path}"))?;
        if !out.status.success() {
            bail!("暂存文件 {rel_path} 失败: {}", combine_output(&out));
        }
    } else {
        let out = run_git_raw(
            &session.merge_work_dir,
            &["rm", "-f", "--ignore-unmatch", "--", rel_path],
        )
        .with_context(|| format!("执行 git rm -f 失败: {rel_path}"))?;
        if !out.status.success() {
            bail!("移除文件 {rel_path} 失败: {}", combine_output(&out));
        }
    }

    mark_entry_resolved(session, rel_path);
    Ok(())
}

fn mark_entry_resolved(session: &mut ActiveMergeSession, rel_path: &str) {
    let abs_path = session.merge_work_dir.join(rel_path);
    let mtime = file_mtime_nanos(&abs_path);
    if let Some(entry) = session
        .conflicts
        .iter_mut()
        .find(|e| e.rel_path == rel_path)
    {
        entry.resolved = true;
        entry.ai_written_pending_review = false;
        entry.last_mtime_nanos = mtime;
    }
}

/// 所有冲突解决后完成合并提交（PushToTarget 模式同步推送远端、安全快进本地 ref 并销毁临时 Worktree）
pub fn finalize_merge_session(session: &ActiveMergeSession) -> Result<String> {
    let remaining = list_unmerged_entries(&session.merge_work_dir)?;
    if !remaining.is_empty() {
        let paths: Vec<String> = remaining.into_iter().map(|(p, _)| p).collect();
        bail!("仍有未解决的冲突文件: {}", paths.join(", "));
    }

    let commit_msg = match session.direction {
        MergeDirection::PullIntoCurrent => format!(
            "chore(合并): 解决冲突并合并 {} 至 {}",
            session.target_branch, session.current_branch
        ),
        MergeDirection::PushToTarget => format!(
            "chore(合并): 解决冲突并合并 {} 至 {}",
            session.current_branch, session.target_branch
        ),
    };
    let commit_out = run_git_raw(
        &session.merge_work_dir,
        &["commit", "--no-edit", "-m", &commit_msg],
    )
    .with_context(|| {
        format!(
            "执行 git commit --no-edit 失败: {}",
            session.merge_work_dir.display()
        )
    })?;
    let commit_raw = combine_output(&commit_out);
    if !commit_out.status.success() {
        bail!("完成合并提交失败: {commit_raw}");
    }

    match session.direction {
        MergeDirection::PullIntoCurrent => Ok(first_line_or(
            &commit_raw,
            &format!("已完成合并并提交到 {}", session.current_branch),
        )),
        MergeDirection::PushToTarget => {
            let refspec = format!("HEAD:refs/heads/{}", session.target_branch);
            let push_out = run_git_raw(
                &session.merge_work_dir,
                &["push", &session.remote_name, &refspec],
            )
            .with_context(|| {
                format!(
                    "执行 git push {} {} 失败",
                    session.remote_name, session.target_branch
                )
            })?;
            if !push_out.status.success() {
                bail!(
                    "推送到 {}/{} 失败: {}",
                    session.remote_name,
                    session.target_branch,
                    combine_output(&push_out)
                );
            }

            let merged_oid = rev_parse_head(&session.merge_work_dir).unwrap_or_default();
            let sync_note = if !merged_oid.is_empty() {
                sync_local_target_after_push(
                    &session.origin_repo_path,
                    &session.remote_name,
                    &session.target_branch,
                    &merged_oid,
                )
            } else {
                None
            };

            if let Some(lease) = &session.lease {
                cleanup_merge_lease(lease)?;
            }

            let base_msg = format!(
                "已解决冲突并推送 {} -> {}/{}",
                session.current_branch, session.remote_name, session.target_branch
            );
            Ok(match sync_note {
                Some(note) => format!("{base_msg}（{note}）"),
                None => base_msg,
            })
        }
    }
}

/// 中止合并会话（正向执行 git merge --abort；反向销毁受管临时 Detached Worktree）
pub fn abort_merge_session(session: &ActiveMergeSession) -> Result<()> {
    match session.direction {
        MergeDirection::PullIntoCurrent => {
            let out = run_git_raw(&session.merge_work_dir, &["merge", "--abort"])
                .with_context(|| format!("执行 git merge --abort 失败: {}", session.merge_work_dir.display()))?;
            if !out.status.success() {
                bail!("中止合并失败: {}", combine_output(&out));
            }
            Ok(())
        }
        MergeDirection::PushToTarget => {
            if let Some(lease) = &session.lease {
                cleanup_merge_lease(lease)?;
            } else if session.merge_work_dir != session.origin_repo_path {
                let wt_str = session.merge_work_dir.to_string_lossy().to_string();
                let _ = run_git_raw(
                    &session.origin_repo_path,
                    &["worktree", "remove", "--force", "--force", &wt_str],
                );
                if session.merge_work_dir.exists() {
                    let _ = fs::remove_dir_all(&session.merge_work_dir);
                }
                let _ = run_git_raw(&session.origin_repo_path, &["worktree", "prune"]);
            }
            Ok(())
        }
    }
}

struct WtCheckout {
    path: PathBuf,
    git_dir: PathBuf,
    in_progress: bool,
}

struct BaseOccupancy {
    unverified: bool,
    checkouts: HashMap<String, Vec<WtCheckout>>,
    rebase_or_bisect: HashSet<String>,
    worktree_paths: Vec<PathBuf>,
}

struct PorcelainWt {
    path: PathBuf,
    branch: Option<String>,
}

fn base_item(branch: &str, status: BaseBranchSyncStatus, detail: String) -> BaseBranchSyncItem {
    BaseBranchSyncItem {
        branch: branch.to_string(),
        status,
        detail,
    }
}

fn unverified_occupancy() -> BaseOccupancy {
    BaseOccupancy {
        unverified: true,
        checkouts: HashMap::new(),
        rebase_or_bisect: HashSet::new(),
        worktree_paths: Vec::new(),
    }
}

fn unquote_git_porcelain(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let Some(inner) = raw.strip_prefix('"') else {
        return Some(raw.to_string());
    };
    let inner = inner.strip_suffix('"')?;
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => return None,
        }
    }
    Some(out)
}

fn take_porcelain_wt(
    entries: &mut Vec<PorcelainWt>,
    path: &mut Option<PathBuf>,
    branch: &mut Option<String>,
) -> bool {
    let Some(path) = path.take() else {
        return false;
    };
    entries.push(PorcelainWt {
        path,
        branch: branch.take(),
    });
    true
}

fn parse_worktree_porcelain(text: &str) -> Option<Vec<PorcelainWt>> {
    let mut entries = Vec::new();
    let mut path = None;
    let mut branch = None;
    let mut started = false;
    for line in text.split_inclusive('\n') {
        let line = line.trim_end_matches(['\n', '\r']);
        if line.is_empty() {
            if started && !take_porcelain_wt(&mut entries, &mut path, &mut branch) {
                return None;
            }
            started = false;
            continue;
        }
        if let Some(rest) = line.strip_prefix("worktree ") {
            if started && !take_porcelain_wt(&mut entries, &mut path, &mut branch) {
                return None;
            }
            path = Some(PathBuf::from(unquote_git_porcelain(rest)?));
            branch = None;
            started = true;
        } else if !started {
            return None;
        } else if let Some(rest) = line.strip_prefix("branch ") {
            branch = Some(unquote_git_porcelain(rest)?);
        }
    }
    if started && !take_porcelain_wt(&mut entries, &mut path, &mut branch) {
        return None;
    }
    if entries.is_empty() { None } else { Some(entries) }
}

fn canonical_dir(path: &Path) -> Option<PathBuf> {
    fs::canonicalize(path).ok()
}

fn same_canonical(left: &Path, right: &Path) -> bool {
    match (canonical_dir(left), canonical_dir(right)) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

fn resolve_git_path(base: &Path, raw: &str) -> PathBuf {
    let path = PathBuf::from(raw.trim());
    if path.is_absolute() {
        path
    } else {
        base.join(path)
    }
}

fn git_stdout(repo_dir: &Path, args: &[&str]) -> Option<String> {
    let out = run_git_raw(repo_dir, args).ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

pub(crate) fn repo_root_owned(repo_dir: &Path) -> bool {
    if !repo_dir.join(".git").exists() {
        return false;
    }
    let Some(toplevel) = git_stdout(repo_dir, &["rev-parse", "--show-toplevel"]) else {
        return false;
    };
    same_canonical(repo_dir, Path::new(&toplevel))
}

/// 核对工作树根、common dir 与 gitdir 登记。调用仓或工作树丢失 `.git` 时 Git 会向上找到父仓，这里直接拒绝。
fn confirm_worktree_git_dir(repo_dir: &Path, worktree: &Path) -> Option<PathBuf> {
    if !repo_root_owned(repo_dir) {
        return None;
    }
    let git_link = worktree.join(".git");
    if !git_link.exists() {
        return None;
    }
    let toplevel = git_stdout(worktree, &["rev-parse", "--show-toplevel"])?;
    if !same_canonical(worktree, Path::new(&toplevel)) {
        return None;
    }
    let wt_common = resolve_git_path(
        worktree,
        &git_stdout(worktree, &["rev-parse", "--git-common-dir"])?,
    );
    let repo_common = resolve_git_path(
        repo_dir,
        &git_stdout(repo_dir, &["rev-parse", "--git-common-dir"])?,
    );
    if !same_canonical(&wt_common, &repo_common) {
        return None;
    }
    let git_dir = resolve_git_path(worktree, &git_stdout(worktree, &["rev-parse", "--git-dir"])?);
    if !git_dir.is_dir() {
        return None;
    }
    if git_link.is_dir() {
        if !same_canonical(&git_dir, &git_link) {
            return None;
        }
    } else {
        let pointed = fs::read_to_string(git_dir.join("gitdir")).ok()?;
        let pointed = resolve_git_path(&git_dir, pointed.trim());
        if !same_canonical(&pointed, &git_link) {
            return None;
        }
    }
    Some(git_dir)
}

fn parse_local_branch_marker(line: &str) -> Result<String, ()> {
    let line = line.trim();
    // `detached HEAD` 含空白，不能当成已解析分支名，否则真实基线对不上占用集合。
    if line.is_empty() || line == "HEAD" || line.contains(char::is_whitespace) {
        return Err(());
    }
    if !line.contains('/') && line.len() >= 40 && line.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(());
    }
    if let Some(rest) = line.strip_prefix("refs/heads/") {
        if rest.is_empty() || rest == "HEAD" || rest.contains(char::is_whitespace) {
            return Err(());
        }
        return Ok(rest.to_string());
    }
    if line.starts_with("refs/") {
        return Err(());
    }
    Ok(line.to_string())
}

/// 目录不存在才是「未进行」。标记缺失、为空或无法解析分支时无法确认占用。
fn read_operation_marker(
    git_dir: &Path,
    dir_rel: Option<&str>,
    file_rel: &str,
) -> Result<Option<String>, ()> {
    let file = git_dir.join(file_rel);
    let dir_exists = dir_rel.is_some_and(|rel| git_dir.join(rel).is_dir());
    match fs::read_to_string(&file) {
        Ok(text) => Ok(Some(parse_local_branch_marker(text.lines().next().unwrap_or(""))?)),
        Err(err) if err.kind() == ErrorKind::NotFound => {
            if dir_exists { Err(()) } else { Ok(None) }
        }
        Err(_) => Err(()),
    }
}

fn git_dir_operation_in_progress(git_dir: &Path) -> bool {
    ["MERGE_HEAD", "REBASE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"]
        .into_iter()
        .any(|name| git_dir.join(name).exists())
}

fn scan_base_occupancy(repo_dir: &Path) -> BaseOccupancy {
    let Ok(out) = run_git_raw(repo_dir, &["worktree", "list", "--porcelain"]) else {
        return unverified_occupancy();
    };
    if !out.status.success() {
        return unverified_occupancy();
    }
    let Some(entries) = parse_worktree_porcelain(&String::from_utf8_lossy(&out.stdout)) else {
        return unverified_occupancy();
    };
    let mut occupancy = BaseOccupancy {
        unverified: false,
        checkouts: HashMap::new(),
        rebase_or_bisect: HashSet::new(),
        worktree_paths: Vec::new(),
    };
    for entry in entries {
        let Some(git_dir) = confirm_worktree_git_dir(repo_dir, &entry.path) else {
            return unverified_occupancy();
        };
        occupancy.worktree_paths.push(entry.path.clone());
        for (dir_rel, file_rel) in [
            (Some("rebase-merge"), "rebase-merge/head-name"),
            (Some("rebase-apply"), "rebase-apply/head-name"),
            (None, "BISECT_START"),
        ] {
            match read_operation_marker(&git_dir, dir_rel, file_rel) {
                Ok(Some(branch)) => {
                    occupancy.rebase_or_bisect.insert(branch);
                }
                Ok(None) => {}
                Err(()) => return unverified_occupancy(),
            }
        }
        let Some(branch_ref) = entry.branch else {
            continue;
        };
        let Some(short) = branch_ref.strip_prefix("refs/heads/") else {
            return unverified_occupancy();
        };
        if short.is_empty() || short == "HEAD" {
            return unverified_occupancy();
        }
        occupancy.checkouts.entry(short.to_string()).or_default().push(WtCheckout {
            path: entry.path,
            git_dir: git_dir.clone(),
            in_progress: git_dir_operation_in_progress(&git_dir),
        });
    }
    occupancy
}

fn worktree_checked_out_branch(worktree: &Path) -> Result<Option<String>, ()> {
    let out = run_git_raw(worktree, &["symbolic-ref", "--quiet", "HEAD"]).map_err(|_| ())?;
    if out.status.success() {
        let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return match name.strip_prefix("refs/heads/") {
            Some(rest) if !rest.is_empty() => Ok(Some(rest.to_string())),
            _ => Err(()),
        };
    }
    // 退出码 1 才是明确的非符号 HEAD。路径失效或 Git 128 不能当成 detached。
    if out.status.code() == Some(1) {
        Ok(None)
    } else {
        Err(())
    }
}

fn recheck_worktree_head(repo_dir: &Path, worktree: &Path) -> Result<Option<String>, ()> {
    if confirm_worktree_git_dir(repo_dir, worktree).is_none() {
        return Err(());
    }
    worktree_checked_out_branch(worktree)
}

fn classify_base_relation(
    repo_dir: &Path,
    local_oid: &str,
    remote_oid: &str,
) -> Result<BaseBranchSyncStatus, ()> {
    if is_ancestor(repo_dir, local_oid, remote_oid).map_err(|_| ())? {
        return Ok(BaseBranchSyncStatus::FastForwarded);
    }
    if is_ancestor(repo_dir, remote_oid, local_oid).map_err(|_| ())? {
        return Ok(BaseBranchSyncStatus::SkippedAhead);
    }
    Ok(BaseBranchSyncStatus::SkippedDiverged)
}

fn relation_skip_item(branch: &str, status: BaseBranchSyncStatus) -> BaseBranchSyncItem {
    match status {
        BaseBranchSyncStatus::SkippedAhead => base_item(
            branch,
            status,
            format!("本地 {branch} 领先 origin/{branch}，已跳过，远端已 fetch 至最新"),
        ),
        BaseBranchSyncStatus::SkippedDiverged => base_item(
            branch,
            status,
            format!("本地 {branch} 与 origin/{branch} 已分叉，已跳过，远端已 fetch 至最新"),
        ),
        _ => base_item(
            branch,
            BaseBranchSyncStatus::SkippedDirtyOrInProgress,
            format!("无法确认分支 {branch} 与 origin/{branch} 的先后关系，已跳过"),
        ),
    }
}

fn fast_forward_unchecked_base(
    repo_dir: &Path,
    branch: &str,
    local_ref: &str,
    local_oid: &str,
    remote_oid: &str,
    occupancy: &BaseOccupancy,
) -> BaseBranchSyncItem {
    if !repo_root_owned(repo_dir) {
        return base_item(
            branch,
            BaseBranchSyncStatus::SkippedDirtyOrInProgress,
            format!("无法确认仓库归属，已跳过 {branch}"),
        );
    }
    if local_ref != format!("refs/heads/{branch}") {
        return base_item(
            branch,
            BaseBranchSyncStatus::SkippedDirtyOrInProgress,
            format!("本地引用 {local_ref} 与分支 {branch} 不一致，已跳过"),
        );
    }
    let mut paths = occupancy.worktree_paths.clone();
    if !paths.iter().any(|path| same_canonical(path, repo_dir)) {
        paths.push(repo_dir.to_path_buf());
    }
    for path in paths {
        match recheck_worktree_head(repo_dir, &path) {
            Ok(Some(head)) if head == branch => {
                return base_item(
                    branch,
                    BaseBranchSyncStatus::SkippedDirtyOrInProgress,
                    format!("写入前发现工作树 HEAD 仍是 {branch}，已跳过 update-ref"),
                );
            }
            Ok(_) => {}
            Err(()) => {
                return base_item(
                    branch,
                    BaseBranchSyncStatus::SkippedDirtyOrInProgress,
                    format!("写入前无法确认工作树 {} 的 HEAD，已跳过", path.display()),
                );
            }
        }
    }
    let relation = match classify_base_relation(repo_dir, local_oid, remote_oid) {
        Ok(status) => status,
        Err(()) => return relation_skip_item(branch, BaseBranchSyncStatus::SkippedDirtyOrInProgress),
    };
    if relation != BaseBranchSyncStatus::FastForwarded {
        return relation_skip_item(branch, relation);
    }
    match run_git_raw(repo_dir, &["update-ref", local_ref, remote_oid, local_oid]) {
        Ok(out) if out.status.success() => base_item(
            branch,
            BaseBranchSyncStatus::FastForwarded,
            format!("已快进本地分支 {branch} 至 origin/{branch}"),
        ),
        Ok(out) => base_item(
            branch,
            BaseBranchSyncStatus::SkippedDirtyOrInProgress,
            format!(
                "快进本地分支 {branch} 失败，未改写引用：{}",
                combine_output(&out)
            ),
        ),
        Err(err) => base_item(
            branch,
            BaseBranchSyncStatus::SkippedDirtyOrInProgress,
            format!("快进本地分支 {branch} 失败，未改写引用：{err}"),
        ),
    }
}

fn fast_forward_checked_out_base(
    repo_dir: &Path,
    branch: &str,
    worktree: &WtCheckout,
    local_oid: &str,
    remote_oid: &str,
) -> BaseBranchSyncItem {
    if !repo_root_owned(repo_dir) {
        return base_item(
            branch,
            BaseBranchSyncStatus::SkippedDirtyOrInProgress,
            format!("无法确认仓库归属，已跳过 {branch}"),
        );
    }
    let dirty = match is_working_tree_dirty(&worktree.path) {
        Ok(dirty) => dirty,
        Err(_) => {
            return base_item(
                branch,
                BaseBranchSyncStatus::SkippedDirtyOrInProgress,
                format!("无法确认分支 {branch} 的工作树是否干净，已跳过"),
            );
        }
    };
    if dirty || worktree.in_progress {
        let detail = if worktree.in_progress {
            format!("分支 {branch} 的工作树有合并、变基、拣选或还原进行中，已跳过")
        } else {
            format!("分支 {branch} 的工作树有未提交改动，已跳过")
        };
        return base_item(branch, BaseBranchSyncStatus::SkippedDirtyOrInProgress, detail);
    }
    let relation = match classify_base_relation(repo_dir, local_oid, remote_oid) {
        Ok(status) => status,
        Err(()) => return relation_skip_item(branch, BaseBranchSyncStatus::SkippedDirtyOrInProgress),
    };
    if relation != BaseBranchSyncStatus::FastForwarded {
        return relation_skip_item(branch, relation);
    }
    match recheck_worktree_head(repo_dir, &worktree.path) {
        Ok(Some(head)) if head == branch => {}
        Ok(_) => {
            return base_item(
                branch,
                BaseBranchSyncStatus::SkippedDirtyOrInProgress,
                format!("写入前工作树 HEAD 不是 {branch}，已跳过"),
            );
        }
        Err(()) => {
            return base_item(
                branch,
                BaseBranchSyncStatus::SkippedDirtyOrInProgress,
                format!("写入前无法确认工作树 HEAD 是否为 {branch}，已跳过"),
            );
        }
    }
    let remote_ref = format!("refs/remotes/origin/{branch}");
    match run_git_raw(&worktree.path, &["merge", "--ff-only", &remote_ref]) {
        Ok(out) if out.status.success() => base_item(
            branch,
            BaseBranchSyncStatus::FastForwarded,
            format!("已快进本地分支 {branch} 至 origin/{branch}"),
        ),
        Ok(out) => {
            let raw = combine_output(&out);
            let detail = if worktree.git_dir.join("MERGE_HEAD").exists() {
                format!("快进 {branch} 失败且工作树进入合并状态，已保留现场未执行 merge --abort：{raw}")
            } else {
                format!("快进 {branch} 失败，未进入合并状态：{raw}")
            };
            base_item(branch, BaseBranchSyncStatus::SkippedDirtyOrInProgress, detail)
        }
        Err(err) => base_item(
            branch,
            BaseBranchSyncStatus::SkippedDirtyOrInProgress,
            format!("快进 {branch} 失败：{err}"),
        ),
    }
}

fn sync_one_recorded_base(
    repo_dir: &Path,
    branch: &str,
    occupancy: &BaseOccupancy,
) -> BaseBranchSyncItem {
    let remote_ref = format!("refs/remotes/origin/{branch}");
    let local_ref = format!("refs/heads/{branch}");
    let Some(remote_oid) = rev_parse_oid(repo_dir, &remote_ref) else {
        return base_item(
            branch,
            BaseBranchSyncStatus::SkippedNoRemote,
            format!("远端 origin/{branch} 不存在，已跳过"),
        );
    };
    let Some(local_oid) = rev_parse_oid(repo_dir, &local_ref) else {
        return base_item(
            branch,
            BaseBranchSyncStatus::SkippedNoLocal,
            format!("本地分支 {branch} 不存在，已跳过"),
        );
    };
    if local_oid == remote_oid {
        return base_item(
            branch,
            BaseBranchSyncStatus::AlreadyUpToDate,
            format!("本地分支 {branch} 与 origin/{branch} 已一致"),
        );
    }
    if occupancy.unverified || occupancy.rebase_or_bisect.contains(branch) {
        let detail = if occupancy.unverified {
            format!("无法确认分支 {branch} 的工作树或变基占用，已跳过")
        } else {
            format!("分支 {branch} 正在游离头变基或二分中，已跳过")
        };
        return base_item(branch, BaseBranchSyncStatus::SkippedDirtyOrInProgress, detail);
    }
    match occupancy.checkouts.get(branch) {
        None => fast_forward_unchecked_base(
            repo_dir,
            branch,
            &local_ref,
            &local_oid,
            &remote_oid,
            occupancy,
        ),
        Some(worktrees) if worktrees.len() != 1 => base_item(
            branch,
            BaseBranchSyncStatus::SkippedDirtyOrInProgress,
            format!("分支 {branch} 被多个工作树检出，已跳过"),
        ),
        Some(worktrees) => fast_forward_checked_out_base(
            repo_dir,
            branch,
            &worktrees[0],
            &local_oid,
            &remote_oid,
        ),
    }
}

/// 阶段三：只快进已记录基线。单条失败写入明细并继续后续分支。
pub(crate) fn sync_recorded_base_branches(
    repo_dir: &Path,
    recorded_bases: &[String],
    current_branch: &str,
) -> Vec<BaseBranchSyncItem> {
    let mut seen = HashSet::new();
    let mut bases = Vec::new();
    for raw in recorded_bases {
        let short = branch_short_name(raw);
        if short.is_empty() || short == "HEAD" || short == current_branch {
            continue;
        }
        if seen.insert(short.clone()) {
            bases.push(short);
        }
    }
    if bases.is_empty() {
        return Vec::new();
    }
    if !repo_root_owned(repo_dir) {
        return bases
            .into_iter()
            .map(|branch| {
                base_item(
                    &branch,
                    BaseBranchSyncStatus::SkippedDirtyOrInProgress,
                    format!("无法确认仓库归属，已跳过 {branch}"),
                )
            })
            .collect();
    }
    let occupancy = scan_base_occupancy(repo_dir);
    bases
        .into_iter()
        .map(|branch| sync_one_recorded_base(repo_dir, &branch, &occupancy))
        .collect()
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("spawn git");
        if !out.status.success() {
            panic!(
                "git {:?} failed in {}:\nstdout: {}\nstderr: {}",
                args,
                dir.display(),
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn init_repo_with_bare_remote(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let bare = root.join("remote.git");
        let main_repo = root.join("main-repo");
        let tmp_wt_root = root.join("tmp-merge-worktrees");
        fs::create_dir_all(&bare).unwrap();
        fs::create_dir_all(&main_repo).unwrap();
        fs::create_dir_all(&tmp_wt_root).unwrap();

        git(&bare, &["init", "--bare"]);
        git(&main_repo, &["init", "-b", "master"]);
        git(&main_repo, &["config", "user.name", "Arbiter Test"]);
        git(&main_repo, &["config", "user.email", "test@arbiter.local"]);
        fs::write(main_repo.join("shared.txt"), "base line\n").unwrap();
        git(&main_repo, &["add", "shared.txt"]);
        git(&main_repo, &["commit", "-m", "initial commit"]);
        git(
            &main_repo,
            &["remote", "add", "origin", bare.to_string_lossy().as_ref()],
        );
        git(&main_repo, &["push", "-u", "origin", "master"]);

        // Create test branch and push it too
        git(&main_repo, &["checkout", "-b", "test"]);
        fs::write(main_repo.join("test-only.txt"), "test base\n").unwrap();
        git(&main_repo, &["add", "test-only.txt"]);
        git(&main_repo, &["commit", "-m", "test base"]);
        git(&main_repo, &["push", "-u", "origin", "test"]);

        // Leave main_repo checked out on `test` to exercise worktree branch lock safety
        (bare, main_repo, tmp_wt_root)
    }

    fn unique_test_dir(tag: &str) -> TempDirGuard {
        let dir = std::env::temp_dir().join(format!("arbiter-git-merge-{tag}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        TempDirGuard(dir)
    }

    #[test]
    fn pull_into_current_clean_merge_and_branch_catalog() {
        let guard = unique_test_dir("pull-clean");
        let (bare, main_repo, _) = init_repo_with_bare_remote(&guard.0);

        // Create upstream remote as second remote
        let upstream_bare = guard.0.join("upstream.git");
        fs::create_dir_all(&upstream_bare).unwrap();
        git(&upstream_bare, &["init", "--bare"]);
        git(
            &main_repo,
            &[
                "remote",
                "add",
                "upstream",
                upstream_bare.to_string_lossy().as_ref(),
            ],
        );
        git(&main_repo, &["push", "upstream", "master"]);

        // Create feature worktree from master
        let wt_dir = guard.0.join("wt-feat");
        git(
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat-a",
                wt_dir.to_string_lossy().as_ref(),
                "master",
            ],
        );
        git(&wt_dir, &["config", "user.name", "Arbiter Test"]);
        git(&wt_dir, &["config", "user.email", "test@arbiter.local"]);

        // Advance test on main_repo & push to bare
        fs::write(main_repo.join("from-test.txt"), "hello from test\n").unwrap();
        git(&main_repo, &["add", "from-test.txt"]);
        git(&main_repo, &["commit", "-m", "advance test"]);
        git(&main_repo, &["push", "origin", "test"]);

        let remotes = crate::list_repo_remotes(&wt_dir).unwrap();
        assert!(remotes.contains(&"origin".to_string()));
        assert!(remotes.contains(&"upstream".to_string()));

        let catalog = crate::list_repo_branches_all(&wt_dir).unwrap();
        assert_eq!(catalog.current_branch, "feat-a");
        assert!(catalog.local_branches.contains(&"feat-a".to_string()));
        assert!(catalog
            .remote_branches
            .iter()
            .any(|g| g.remote == "origin" && g.branches.contains(&"origin/test".to_string())));
        assert!(catalog
            .remote_branches
            .iter()
            .any(|g| g.remote == "upstream" && g.branches.contains(&"upstream/master".to_string())));

        // Dirty check & stash
        assert!(!crate::is_working_tree_dirty(&wt_dir).unwrap());
        fs::write(wt_dir.join("dirty.txt"), "wip\n").unwrap();
        assert!(crate::is_working_tree_dirty(&wt_dir).unwrap());
        crate::stash_working_tree(&wt_dir, "before pull").unwrap();
        assert!(!crate::is_working_tree_dirty(&wt_dir).unwrap());

        let outcome =
            start_pull_into_current("demo", &wt_dir, &main_repo, "origin/test", Some("origin"))
                .unwrap();
        match outcome {
            MergeOutcome::Merged { .. } => {}
            MergeOutcome::Conflicts(_) => panic!("expected clean merge"),
        }
        assert!(wt_dir.join("from-test.txt").is_file());
        let _ = bare;
    }

    #[test]
    fn push_to_target_clean_when_target_checked_out_in_main_repo() {
        let guard = unique_test_dir("push-clean-locked");
        let (bare, main_repo, tmp_wt_root) = init_repo_with_bare_remote(&guard.0);
        // main_repo is currently on `test`!
        let main_test_before = git(&main_repo, &["rev-parse", "HEAD"]);

        let wt_dir = guard.0.join("wt-feat");
        git(
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat-push",
                wt_dir.to_string_lossy().as_ref(),
                "master",
            ],
        );
        git(&wt_dir, &["config", "user.name", "Arbiter Test"]);
        git(&wt_dir, &["config", "user.email", "test@arbiter.local"]);
        fs::write(wt_dir.join("feature.txt"), "feature code\n").unwrap();
        git(&wt_dir, &["add", "feature.txt"]);
        git(&wt_dir, &["commit", "-m", "add feature"]);
        let feat_head_before = git(&wt_dir, &["rev-parse", "HEAD"]);

        let outcome = start_push_to_target_in(
            "demo",
            &wt_dir,
            &main_repo,
            "origin",
            "test",
            &tmp_wt_root,
        )
        .unwrap();

        match outcome {
            MergeOutcome::Merged { summary } => {
                assert!(
                    summary.contains("主仓工作目录未受干扰"),
                    "unexpected summary: {summary}"
                );
            }
            MergeOutcome::Conflicts(_) => panic!("expected clean push merge"),
        }

        // Verify remote `test` received the merge commit with feature.txt
        let remote_files = git(&bare, &["ls-tree", "-r", "--name-only", "refs/heads/test"]);
        assert!(remote_files.lines().any(|l| l == "feature.txt"));
        assert!(remote_files.lines().any(|l| l == "test-only.txt"));

        // Verify main_repo HEAD & working directory were NOT modified or polluted
        assert_eq!(git(&main_repo, &["rev-parse", "HEAD"]), main_test_before);
        assert!(!main_repo.join("feature.txt").exists());

        // Verify feat-push branch history was NOT modified (no reverse merge of test into feat-push)
        assert_eq!(git(&wt_dir, &["rev-parse", "HEAD"]), feat_head_before);
        assert!(!wt_dir.join("test-only.txt").exists());

        // Verify temp worktree & lease were cleaned up
        assert_eq!(fs::read_dir(&tmp_wt_root).unwrap().count(), 0);
        let wt_list = git(&main_repo, &["worktree", "list"]);
        assert!(!wt_list.contains("tmp-merge-worktrees"));
    }

    #[test]
    fn push_to_target_conflict_stage_mapping_and_finalize() {
        let guard = unique_test_dir("push-conflict");
        let (bare, main_repo, tmp_wt_root) = init_repo_with_bare_remote(&guard.0);

        // Create feature worktree from master
        let wt_dir = guard.0.join("wt-feat");
        git(
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat-conflict",
                wt_dir.to_string_lossy().as_ref(),
                "master",
            ],
        );
        git(&wt_dir, &["config", "user.name", "Arbiter Test"]);
        git(&wt_dir, &["config", "user.email", "test@arbiter.local"]);

        // Modify shared.txt differently in `test` (main_repo, push to origin) and `feat-conflict`
        fs::write(main_repo.join("shared.txt"), "from test branch\n").unwrap();
        git(&main_repo, &["add", "shared.txt"]);
        git(&main_repo, &["commit", "-m", "test modifies shared"]);
        git(&main_repo, &["push", "origin", "test"]);

        fs::write(wt_dir.join("shared.txt"), "from feature branch\n").unwrap();
        git(&wt_dir, &["add", "shared.txt"]);
        git(&wt_dir, &["commit", "-m", "feat modifies shared"]);

        // Delete a file in feat-conflict that test modified -> UD in temp worktree
        fs::write(main_repo.join("del-test.txt"), "modified in test\n").unwrap();
        git(&main_repo, &["add", "del-test.txt"]);
        git(&main_repo, &["commit", "-m", "test adds del-test"]);
        git(&main_repo, &["push", "origin", "test"]);

        let outcome = start_push_to_target_in(
            "demo",
            &wt_dir,
            &main_repo,
            "origin",
            "test",
            &tmp_wt_root,
        )
        .unwrap();

        let mut session = match outcome {
            MergeOutcome::Conflicts(s) => s,
            MergeOutcome::Merged { .. } => panic!("expected conflicts"),
        };

        // Verify direction-safe mapping:
        // Left = feat-conflict (stage 3), Right = test (stage 2)
        assert_eq!(session.direction, MergeDirection::PushToTarget);
        assert_eq!(session.left_branch, "feat-conflict");
        assert_eq!(session.left_stage, 3);
        assert_eq!(session.right_branch, "test");
        assert_eq!(session.right_stage, 2);
        assert!(session.lease.is_some());
        assert_eq!(session.conflicts.len(), 1);
        assert_eq!(session.conflicts[0].rel_path, "shared.txt");
        assert_eq!(session.conflicts[0].kind, ConflictKind::BothModified);

        let contents = read_three_way_contents(&session, "shared.txt").unwrap();
        assert_eq!(contents.base.as_deref(), Some("base line\n"));
        assert_eq!(contents.left.as_deref(), Some("from feature branch\n"));
        assert_eq!(contents.right.as_deref(), Some("from test branch\n"));

        // Resolve using Left (feat-conflict -> stage 3)
        resolve_conflict_use_side(&mut session, "shared.txt", ConflictSide::Left).unwrap();
        assert!(session.conflicts[0].resolved);
        assert_eq!(
            fs::read_to_string(session.merge_work_dir.join("shared.txt")).unwrap(),
            "from feature branch\n"
        );

        let summary = finalize_merge_session(&session).unwrap();
        assert!(summary.contains("feat-conflict"));

        let remote_shared = git(&bare, &["show", "refs/heads/test:shared.txt"]);
        assert_eq!(remote_shared, "from feature branch");
        assert_eq!(fs::read_dir(&tmp_wt_root).unwrap().count(), 0);
    }

    #[test]
    fn ai_write_detection_and_abort_cleanup() {
        let guard = unique_test_dir("ai-abort");
        let (_bare, main_repo, tmp_wt_root) = init_repo_with_bare_remote(&guard.0);

        let wt_dir = guard.0.join("wt-feat");
        git(
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat-ai",
                wt_dir.to_string_lossy().as_ref(),
                "master",
            ],
        );
        git(&wt_dir, &["config", "user.name", "Arbiter Test"]);
        git(&wt_dir, &["config", "user.email", "test@arbiter.local"]);

        fs::write(main_repo.join("shared.txt"), "from test\n").unwrap();
        git(&main_repo, &["add", "shared.txt"]);
        git(&main_repo, &["commit", "-m", "test change"]);
        git(&main_repo, &["push", "origin", "test"]);

        fs::write(wt_dir.join("shared.txt"), "from feat\n").unwrap();
        git(&wt_dir, &["add", "shared.txt"]);
        git(&wt_dir, &["commit", "-m", "feat change"]);

        let outcome = start_push_to_target_in(
            "demo",
            &wt_dir,
            &main_repo,
            "origin",
            "test",
            &tmp_wt_root,
        )
        .unwrap();
        let mut session = match outcome {
            MergeOutcome::Conflicts(s) => s,
            MergeOutcome::Merged { .. } => panic!("expected conflicts"),
        };

        // Simulate AI writing resolved content without git add
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(
            session.merge_work_dir.join("shared.txt"),
            "ai merged content\n",
        )
        .unwrap();
        refresh_conflict_entries(&mut session).unwrap();
        assert!(!session.conflicts[0].resolved);
        assert!(session.conflicts[0].ai_written_pending_review);

        // Abort should clean up temp worktree and lease
        abort_merge_session(&session).unwrap();
        assert_eq!(fs::read_dir(&tmp_wt_root).unwrap().count(), 0);
        assert!(!git(&main_repo, &["worktree", "list"]).contains("tmp-merge-worktrees"));
    }

    #[test]
    fn orphan_cleanup_removes_dead_pid_worktree_and_keeps_live_pid() {
        let guard = unique_test_dir("orphan");
        let (_bare, main_repo, tmp_wt_root) = init_repo_with_bare_remote(&guard.0);

        // Spawn a short-lived process and wait for exit to get a guaranteed dead PID
        let mut child = Command::new("git").arg("--version").spawn().unwrap();
        let dead_pid = child.id();
        let _ = child.wait();

        let dead_wt = tmp_wt_root.join("demo-dead-11112222");
        let base_oid = git(&main_repo, &["rev-parse", "master"]);
        git(
            &main_repo,
            &[
                "worktree",
                "add",
                "--detach",
                dead_wt.to_string_lossy().as_ref(),
                &base_oid,
            ],
        );
        let dead_lease = MergeWorktreeLease {
            id: "demo-dead-11112222".to_string(),
            pid: dead_pid,
            origin_repo_path: main_repo.clone(),
            worktree_path: dead_wt.clone(),
            target_branch: "test".to_string(),
            remote_name: "origin".to_string(),
            created_at: now_unix_secs(),
        };
        fs::write(
            tmp_wt_root.join("demo-dead-11112222.meta.json"),
            serde_json::to_string_pretty(&dead_lease).unwrap(),
        )
        .unwrap();

        let live_wt = tmp_wt_root.join("demo-live-33334444");
        git(
            &main_repo,
            &[
                "worktree",
                "add",
                "--detach",
                live_wt.to_string_lossy().as_ref(),
                &base_oid,
            ],
        );
        let live_lease = MergeWorktreeLease {
            id: "demo-live-33334444".to_string(),
            pid: std::process::id(),
            origin_repo_path: main_repo.clone(),
            worktree_path: live_wt.clone(),
            target_branch: "test".to_string(),
            remote_name: "origin".to_string(),
            created_at: now_unix_secs(),
        };
        fs::write(
            tmp_wt_root.join("demo-live-33334444.meta.json"),
            serde_json::to_string_pretty(&live_lease).unwrap(),
        )
        .unwrap();

        let cleaned = cleanup_orphan_merge_worktrees_in(&tmp_wt_root);
        assert_eq!(cleaned, 1);
        assert!(!dead_wt.exists());
        assert!(!tmp_wt_root.join("demo-dead-11112222.meta.json").exists());
        assert!(live_wt.exists());
        assert!(tmp_wt_root.join("demo-live-33334444.meta.json").exists());

        cleanup_merge_lease(&live_lease).unwrap();
        assert!(!live_wt.exists());
    }

    #[test]
    fn pull_into_current_conflict_write_stage_and_abort() {
        let guard = unique_test_dir("pull-conflict");
        let (_bare, main_repo, _) = init_repo_with_bare_remote(&guard.0);

        let wt_dir = guard.0.join("wt-feat");
        git(
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat-pull-conflict",
                wt_dir.to_string_lossy().as_ref(),
                "master",
            ],
        );
        git(&wt_dir, &["config", "user.name", "Arbiter Test"]);
        git(&wt_dir, &["config", "user.email", "test@arbiter.local"]);

        fs::write(main_repo.join("shared.txt"), "test version\n").unwrap();
        git(&main_repo, &["add", "shared.txt"]);
        git(&main_repo, &["commit", "-m", "test edits shared"]);
        git(&main_repo, &["push", "origin", "test"]);

        fs::write(wt_dir.join("shared.txt"), "feat version\n").unwrap();
        git(&wt_dir, &["add", "shared.txt"]);
        git(&wt_dir, &["commit", "-m", "feat edits shared"]);

        let outcome =
            start_pull_into_current("demo", &wt_dir, &main_repo, "origin/test", Some("origin"))
                .unwrap();
        let session = match outcome {
            MergeOutcome::Conflicts(s) => s,
            MergeOutcome::Merged { .. } => panic!("expected conflict"),
        };

        // Forward pull mapping: Left = feat-pull-conflict (:2:), Right = origin/test (:3:)
        assert_eq!(session.direction, MergeDirection::PullIntoCurrent);
        assert_eq!(session.left_branch, "feat-pull-conflict");
        assert_eq!(session.left_stage, 2);
        assert_eq!(session.right_branch, "origin/test");
        assert_eq!(session.right_stage, 3);
        assert!(session.lease.is_none());

        let contents = read_three_way_contents(&session, "shared.txt").unwrap();
        assert!(!contents.is_binary);
        assert_eq!(contents.left.as_deref(), Some("feat version\n"));
        assert_eq!(contents.right.as_deref(), Some("test version\n"));

        // Abort restores clean working tree
        abort_merge_session(&session).unwrap();
        assert!(!crate::is_merging(&wt_dir));
        assert_eq!(
            fs::read_to_string(wt_dir.join("shared.txt")).unwrap(),
            "feat version\n"
        );

        // Re-run and resolve via write_and_stage_resolved_file + finalize
        let outcome2 =
            start_pull_into_current("demo", &wt_dir, &main_repo, "origin/test", Some("origin"))
                .unwrap();
        let mut session2 = match outcome2 {
            MergeOutcome::Conflicts(s) => s,
            MergeOutcome::Merged { .. } => panic!("expected conflict"),
        };
        write_and_stage_resolved_file(&mut session2, "shared.txt", "combined version\n").unwrap();
        assert!(session2.conflicts[0].resolved);
        let msg = finalize_merge_session(&session2).unwrap();
        assert!(!msg.is_empty());
        assert!(!crate::is_merging(&wt_dir));
        assert_eq!(
            fs::read_to_string(wt_dir.join("shared.txt")).unwrap(),
            "combined version\n"
        );
    }

    #[test]
    fn delete_modify_binary_and_stage_working_file() {
        let guard = unique_test_dir("du-bin");
        let (bare, main_repo, tmp_wt_root) = init_repo_with_bare_remote(&guard.0);

        // Add files on master first so both branches share base
        git(&main_repo, &["checkout", "master"]);
        fs::write(main_repo.join("gone.txt"), "base gone\n").unwrap();
        fs::write(main_repo.join("data.bin"), b"\x00\x01\x02").unwrap();
        git(&main_repo, &["add", "gone.txt", "data.bin"]);
        git(&main_repo, &["commit", "-m", "add gone and bin"]);
        git(&main_repo, &["push", "origin", "master"]);

        // Branch `release` (not checked out in main_repo at end) modifies gone.txt & data.bin
        git(&main_repo, &["checkout", "-b", "release", "master"]);
        fs::write(main_repo.join("gone.txt"), "release edited\n").unwrap();
        fs::write(main_repo.join("data.bin"), b"\x00\x09\x08").unwrap();
        git(&main_repo, &["add", "gone.txt", "data.bin"]);
        git(&main_repo, &["commit", "-m", "release edits"]);
        git(&main_repo, &["push", "-u", "origin", "release"]);

        // Switch main_repo back to `test` so `release` is NOT checked out anywhere
        git(&main_repo, &["checkout", "test"]);

        // Create feat-del from master: deletes gone.txt, changes data.bin differently
        let wt_dir = guard.0.join("wt-del");
        git(
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat-del",
                wt_dir.to_string_lossy().as_ref(),
                "master",
            ],
        );
        git(&wt_dir, &["config", "user.name", "Arbiter Test"]);
        git(&wt_dir, &["config", "user.email", "test@arbiter.local"]);
        git(&wt_dir, &["rm", "gone.txt"]);
        fs::write(wt_dir.join("data.bin"), b"\x00\x03\x04").unwrap();
        git(&wt_dir, &["add", "data.bin"]);
        git(&wt_dir, &["commit", "-m", "feat deletes gone and edits bin"]);

        let outcome = start_push_to_target_in(
            "demo",
            &wt_dir,
            &main_repo,
            "origin",
            "release",
            &tmp_wt_root,
        )
        .unwrap();
        let mut session = match outcome {
            MergeOutcome::Conflicts(s) => s,
            MergeOutcome::Merged { .. } => panic!("expected conflicts"),
        };

        assert_eq!(session.conflicts.len(), 2);
        let bin_entry = session
            .conflicts
            .iter()
            .find(|e| e.rel_path == "data.bin")
            .unwrap();
        assert!(bin_entry.is_binary);
        let gone_entry = session
            .conflicts
            .iter()
            .find(|e| e.rel_path == "gone.txt")
            .unwrap();
        assert_eq!(gone_entry.kind, ConflictKind::DeletedByThem);

        let bin_three_way = read_three_way_contents(&session, "data.bin").unwrap();
        assert!(bin_three_way.is_binary);

        // Adopt Left (feat-del, which deleted gone.txt -> git rm -f) and Right (release -> data.bin)
        resolve_conflict_use_side(&mut session, "gone.txt", ConflictSide::Left).unwrap();
        assert!(!session.merge_work_dir.join("gone.txt").exists());
        resolve_conflict_use_side(&mut session, "data.bin", ConflictSide::Right).unwrap();
        assert_eq!(
            fs::read(session.merge_work_dir.join("data.bin")).unwrap(),
            b"\x00\x09\x08"
        );

        let summary = finalize_merge_session(&session).unwrap();
        // `release` was NOT checked out in any worktree, so local `refs/heads/release` fast-forwarded too!
        assert!(!summary.contains("主仓工作目录未受干扰"));
        let local_rel_oid = git(&main_repo, &["rev-parse", "refs/heads/release"]);
        let remote_rel_oid = git(&bare, &["rev-parse", "refs/heads/release"]);
        assert_eq!(local_rel_oid, remote_rel_oid);
        assert_eq!(
            fs::read(&bare.join("HEAD")).is_ok(),
            true
        );
    }

    #[test]
    fn stage_working_file_handles_add_and_delete() {
        let guard = unique_test_dir("stage-working");
        let (_bare, main_repo, _) = init_repo_with_bare_remote(&guard.0);

        let wt_dir = guard.0.join("wt-stage");
        git(
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat-stage",
                wt_dir.to_string_lossy().as_ref(),
                "master",
            ],
        );
        git(&wt_dir, &["config", "user.name", "Arbiter Test"]);
        git(&wt_dir, &["config", "user.email", "test@arbiter.local"]);

        fs::write(main_repo.join("shared.txt"), "test side\n").unwrap();
        git(&main_repo, &["add", "shared.txt"]);
        git(&main_repo, &["commit", "-m", "test edit"]);
        git(&main_repo, &["push", "origin", "test"]);

        fs::write(wt_dir.join("shared.txt"), "feat side\n").unwrap();
        git(&wt_dir, &["add", "shared.txt"]);
        git(&wt_dir, &["commit", "-m", "feat edit"]);

        let outcome =
            start_pull_into_current("demo", &wt_dir, &main_repo, "origin/test", Some("origin"))
                .unwrap();
        let mut session = match outcome {
            MergeOutcome::Conflicts(s) => s,
            MergeOutcome::Merged { .. } => panic!("expected conflict"),
        };

        fs::write(wt_dir.join("shared.txt"), "manually edited\n").unwrap();
        stage_working_file(&mut session, "shared.txt").unwrap();
        assert!(session.conflicts[0].resolved);
        finalize_merge_session(&session).unwrap();
        assert_eq!(
            fs::read_to_string(wt_dir.join("shared.txt")).unwrap(),
            "manually edited\n"
        );
    }

    fn clone_bare_peer(bare: &Path, peer_dir: &Path) {
        let out = Command::new("git")
            .args([
                "clone",
                bare.to_string_lossy().as_ref(),
                peer_dir.to_string_lossy().as_ref(),
            ])
            .output()
            .expect("spawn git clone");
        assert!(
            out.status.success(),
            "git clone failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        git(peer_dir, &["config", "user.name", "Peer User"]);
        git(peer_dir, &["config", "user.email", "peer@arbiter.local"]);
    }

    #[test]
    fn pre_merge_sync_fast_forwards_both_branches_and_respects_dirty_wt() {
        let guard = unique_test_dir("pre-sync-ff");
        let (bare, main_repo, tmp_wt_root) = init_repo_with_bare_remote(&guard.0);

        // Create `release` (not checked out in main_repo) and push it to origin
        git(&main_repo, &["checkout", "-b", "release", "master"]);
        fs::write(main_repo.join("release.txt"), "release v1\n").unwrap();
        git(&main_repo, &["add", "release.txt"]);
        git(&main_repo, &["commit", "-m", "release v1"]);
        git(&main_repo, &["push", "-u", "origin", "release"]);
        git(&main_repo, &["checkout", "test"]);

        // Create feature worktree `feat-sync` tracking `origin/feat-sync`
        let wt_dir = guard.0.join("wt-feat-sync");
        git(
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat-sync",
                wt_dir.to_string_lossy().as_ref(),
                "master",
            ],
        );
        git(&wt_dir, &["config", "user.name", "Arbiter Test"]);
        git(&wt_dir, &["config", "user.email", "test@arbiter.local"]);
        fs::write(wt_dir.join("feat.txt"), "feat v1\n").unwrap();
        git(&wt_dir, &["add", "feat.txt"]);
        git(&wt_dir, &["commit", "-m", "feat v1"]);
        git(&wt_dir, &["push", "-u", "origin", "feat-sync"]);

        // Peer advances both `origin/feat-sync` and `origin/release`
        let peer_dir = guard.0.join("peer");
        clone_bare_peer(&bare, &peer_dir);

        git(&peer_dir, &["checkout", "-b", "feat-sync", "origin/feat-sync"]);
        fs::write(peer_dir.join("peer-feat.txt"), "from peer feat\n").unwrap();
        git(&peer_dir, &["add", "peer-feat.txt"]);
        git(&peer_dir, &["commit", "-m", "peer advances feat-sync"]);
        git(&peer_dir, &["push", "origin", "feat-sync"]);

        git(&peer_dir, &["checkout", "-b", "release", "origin/release"]);
        fs::write(peer_dir.join("peer-release.txt"), "from peer release\n").unwrap();
        git(&peer_dir, &["add", "peer-release.txt"]);
        git(&peer_dir, &["commit", "-m", "peer advances release"]);
        git(&peer_dir, &["push", "origin", "release"]);

        let report =
            sync_branches_before_merge(&wt_dir, &main_repo, Some("origin"), "origin/release")
                .unwrap();
        assert_eq!(report.current_branch, "feat-sync");
        assert_eq!(
            report.current_outcome,
            PreMergeBranchSyncOutcome::FastForwarded
        );
        assert_eq!(report.target_branch, "release");
        assert_eq!(
            report.target_outcome,
            PreMergeBranchSyncOutcome::FastForwarded
        );
        assert!(wt_dir.join("peer-feat.txt").is_file());
        assert_eq!(
            git(&main_repo, &["rev-parse", "refs/heads/release"]),
            git(&bare, &["rev-parse", "refs/heads/release"])
        );

        // Dirty working tree skips ff-only on current branch without failing
        git(&peer_dir, &["checkout", "feat-sync"]);
        fs::write(peer_dir.join("peer-feat-2.txt"), "from peer feat 2\n").unwrap();
        git(&peer_dir, &["add", "peer-feat-2.txt"]);
        git(&peer_dir, &["commit", "-m", "peer advances feat-sync 2"]);
        git(&peer_dir, &["push", "origin", "feat-sync"]);

        fs::write(wt_dir.join("dirty.tmp"), "uncommitted\n").unwrap();
        let dirty_report =
            sync_branches_before_merge(&wt_dir, &main_repo, Some("origin"), "release").unwrap();
        assert_eq!(
            dirty_report.current_outcome,
            PreMergeBranchSyncOutcome::SkippedDirty
        );
        assert_eq!(
            dirty_report.target_outcome,
            PreMergeBranchSyncOutcome::UpToDate
        );
        assert!(!wt_dir.join("peer-feat-2.txt").exists());
        fs::remove_file(wt_dir.join("dirty.tmp")).unwrap();

        // Now clean wt_dir + advance `origin/release` again and run `start_push_to_target_in`
        git(&peer_dir, &["checkout", "release"]);
        fs::write(peer_dir.join("peer-release-2.txt"), "from peer release 2\n").unwrap();
        git(&peer_dir, &["add", "peer-release-2.txt"]);
        git(&peer_dir, &["commit", "-m", "peer advances release 2"]);
        git(&peer_dir, &["push", "origin", "release"]);

        let outcome = start_push_to_target_in(
            "demo",
            &wt_dir,
            &main_repo,
            "origin",
            "release",
            &tmp_wt_root,
        )
        .unwrap();
        match outcome {
            MergeOutcome::Merged { .. } => {}
            MergeOutcome::Conflicts(_) => panic!("expected clean merge"),
        }
        assert!(wt_dir.join("peer-feat-2.txt").is_file());
        let remote_files = git(&bare, &["ls-tree", "-r", "--name-only", "refs/heads/release"]);
        assert!(remote_files.lines().any(|l| l == "peer-feat-2.txt"));
        assert!(remote_files.lines().any(|l| l == "peer-release-2.txt"));
        assert_eq!(
            git(&main_repo, &["rev-parse", "refs/heads/release"]),
            git(&bare, &["rev-parse", "refs/heads/release"])
        );
    }

    #[test]
    fn pre_merge_sync_skips_gracefully_without_remote_branch() {
        let guard = unique_test_dir("pre-sync-no-remote");

        // 1) Pure local repo with no remotes
        let local_repo = guard.0.join("local-only");
        fs::create_dir_all(&local_repo).unwrap();
        git(&local_repo, &["init", "-b", "main"]);
        git(&local_repo, &["config", "user.name", "Arbiter Test"]);
        git(&local_repo, &["config", "user.email", "test@arbiter.local"]);
        fs::write(local_repo.join("base.txt"), "base\n").unwrap();
        git(&local_repo, &["add", "base.txt"]);
        git(&local_repo, &["commit", "-m", "init"]);

        git(&local_repo, &["checkout", "-b", "topic-local"]);
        fs::write(local_repo.join("topic.txt"), "topic\n").unwrap();
        git(&local_repo, &["add", "topic.txt"]);
        git(&local_repo, &["commit", "-m", "topic commit"]);
        git(&local_repo, &["checkout", "main"]);

        let report =
            sync_branches_before_merge(&local_repo, &local_repo, None, "topic-local").unwrap();
        assert_eq!(
            report.current_outcome,
            PreMergeBranchSyncOutcome::SkippedNoRemote
        );
        assert_eq!(
            report.target_outcome,
            PreMergeBranchSyncOutcome::SkippedNoRemote
        );

        let pull_res =
            start_pull_into_current("local", &local_repo, &local_repo, "topic-local", None)
                .unwrap();
        match pull_res {
            MergeOutcome::Merged { .. } => {}
            MergeOutcome::Conflicts(_) => panic!("expected clean local merge"),
        }
        assert!(local_repo.join("topic.txt").is_file());

        // 2) Repo with bare remote, but neither current nor target branch exists on remote
        let (_bare, main_repo, _) = init_repo_with_bare_remote(&guard.0);
        git(&main_repo, &["checkout", "-b", "unpushed-src", "master"]);
        fs::write(main_repo.join("unpushed.txt"), "local src\n").unwrap();
        git(&main_repo, &["add", "unpushed.txt"]);
        git(&main_repo, &["commit", "-m", "unpushed src"]);

        let wt_dir = guard.0.join("wt-unpushed");
        git(
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "unpushed-cur",
                wt_dir.to_string_lossy().as_ref(),
                "master",
            ],
        );
        git(&wt_dir, &["config", "user.name", "Arbiter Test"]);
        git(&wt_dir, &["config", "user.email", "test@arbiter.local"]);

        let report2 =
            sync_branches_before_merge(&wt_dir, &main_repo, Some("origin"), "unpushed-src")
                .unwrap();
        assert_eq!(
            report2.current_outcome,
            PreMergeBranchSyncOutcome::SkippedNoRemote
        );
        assert_eq!(
            report2.target_outcome,
            PreMergeBranchSyncOutcome::SkippedNoRemote
        );

        let pull_res2 =
            start_pull_into_current("demo", &wt_dir, &main_repo, "unpushed-src", None).unwrap();
        match pull_res2 {
            MergeOutcome::Merged { .. } => {}
            MergeOutcome::Conflicts(_) => panic!("expected clean local merge"),
        }
        assert!(wt_dir.join("unpushed.txt").is_file());
    }

    #[test]
    fn pre_merge_sync_bails_on_diverged_branches() {
        let guard = unique_test_dir("pre-sync-diverged");
        let (bare, main_repo, tmp_wt_root) = init_repo_with_bare_remote(&guard.0);

        // Setup non-checked-out `release` branch and `feat-div` worktree
        git(&main_repo, &["checkout", "-b", "release", "master"]);
        fs::write(main_repo.join("rel.txt"), "rel base\n").unwrap();
        git(&main_repo, &["add", "rel.txt"]);
        git(&main_repo, &["commit", "-m", "rel base"]);
        git(&main_repo, &["push", "-u", "origin", "release"]);
        git(&main_repo, &["checkout", "test"]);

        let wt_dir = guard.0.join("wt-div");
        git(
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat-div",
                wt_dir.to_string_lossy().as_ref(),
                "master",
            ],
        );
        git(&wt_dir, &["config", "user.name", "Arbiter Test"]);
        git(&wt_dir, &["config", "user.email", "test@arbiter.local"]);
        git(&wt_dir, &["push", "-u", "origin", "feat-div"]);

        // 1) Diverge `feat-div` (local commit vs peer remote commit)
        let peer_dir = guard.0.join("peer");
        clone_bare_peer(&bare, &peer_dir);
        git(&peer_dir, &["checkout", "-b", "feat-div", "origin/feat-div"]);
        fs::write(peer_dir.join("remote-div.txt"), "remote\n").unwrap();
        git(&peer_dir, &["add", "remote-div.txt"]);
        git(&peer_dir, &["commit", "-m", "remote commit"]);
        git(&peer_dir, &["push", "origin", "feat-div"]);

        fs::write(wt_dir.join("local-div.txt"), "local\n").unwrap();
        git(&wt_dir, &["add", "local-div.txt"]);
        git(&wt_dir, &["commit", "-m", "local commit"]);
        let local_feat_head = git(&wt_dir, &["rev-parse", "HEAD"]);

        let err_cur =
            sync_branches_before_merge(&wt_dir, &main_repo, Some("origin"), "origin/test")
                .unwrap_err();
        assert!(
            err_cur.to_string().contains("分叉"),
            "unexpected error: {err_cur}"
        );
        assert_eq!(git(&wt_dir, &["rev-parse", "HEAD"]), local_feat_head);

        let pull_err =
            start_pull_into_current("demo", &wt_dir, &main_repo, "origin/test", Some("origin"))
                .unwrap_err();
        assert!(
            pull_err.to_string().contains("分叉"),
            "unexpected pull error: {pull_err}"
        );
        assert!(!crate::is_merging(&wt_dir));

        // 2) Create a clean worktree `wt-clean` and diverge target `release`
        let wt_clean = guard.0.join("wt-clean");
        git(
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat-clean",
                wt_clean.to_string_lossy().as_ref(),
                "master",
            ],
        );
        git(&wt_clean, &["config", "user.name", "Arbiter Test"]);
        git(&wt_clean, &["config", "user.email", "test@arbiter.local"]);

        // Peer advances `origin/release`
        git(&peer_dir, &["checkout", "-b", "release", "origin/release"]);
        fs::write(peer_dir.join("peer-rel-div.txt"), "peer\n").unwrap();
        git(&peer_dir, &["add", "peer-rel-div.txt"]);
        git(&peer_dir, &["commit", "-m", "peer rel commit"]);
        git(&peer_dir, &["push", "origin", "release"]);

        // Main repo advances local `release` independently without pushing (then switches away)
        git(&main_repo, &["checkout", "release"]);
        fs::write(main_repo.join("local-rel-div.txt"), "local\n").unwrap();
        git(&main_repo, &["add", "local-rel-div.txt"]);
        git(&main_repo, &["commit", "-m", "local rel commit"]);
        let local_rel_head = git(&main_repo, &["rev-parse", "HEAD"]);
        git(&main_repo, &["checkout", "test"]);

        let err_target =
            sync_branches_before_merge(&wt_clean, &main_repo, Some("origin"), "release")
                .unwrap_err();
        assert!(
            err_target.to_string().contains("分叉"),
            "unexpected error: {err_target}"
        );
        assert_eq!(
            git(&main_repo, &["rev-parse", "refs/heads/release"]),
            local_rel_head
        );

        let push_err = start_push_to_target_in(
            "demo",
            &wt_clean,
            &main_repo,
            "origin",
            "release",
            &tmp_wt_root,
        )
        .unwrap_err();
        assert!(
            push_err.to_string().contains("分叉"),
            "unexpected push error: {push_err}"
        );
        assert_eq!(fs::read_dir(&tmp_wt_root).unwrap().count(), 0);
    }
}
