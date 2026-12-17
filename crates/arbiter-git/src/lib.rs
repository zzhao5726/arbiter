//! Arbiter 多子仓 Git 状态监控、行级 Diff 与 IDEA 风格版本控制动作引擎

pub mod merge;
pub use merge::*;
pub mod three_way;
pub use three_way::*;

use std::collections::{BTreeSet, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use arbiter_workspace::{RootProject, Workspace, WorkspaceKind};
use serde::{Deserialize, Serialize};
use similar::{ChangeTag, TextDiff};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileChangeKind {
    Modified,
    Added,
    Deleted,
    Untracked,
    Renamed,
    Conflicted,
}

impl FileChangeKind {
    pub fn badge(&self) -> &'static str {
        match self {
            FileChangeKind::Modified => "M",
            FileChangeKind::Added => "A",
            FileChangeKind::Deleted => "D",
            FileChangeKind::Untracked => "?",
            FileChangeKind::Renamed => "R",
            FileChangeKind::Conflicted => "U",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangedFile {
    pub rel_path: String,
    pub kind: FileChangeKind,
    #[serde(default)]
    pub orig_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoDiffGroup {
    pub repo_name: String,
    pub repo_path: PathBuf,
    pub branch: String,
    pub files: Vec<ChangedFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoGitStatus {
    pub repo_name: String,
    pub repo_path: PathBuf,
    pub is_worktree: bool,
    pub branch: String,
    pub base_branch: String,
    #[serde(default)]
    pub base_ref: String,
    pub ahead: usize,
    pub behind: usize,
    pub merging: bool,
    pub stash_count: usize,
    pub files: Vec<ChangedFile>,
    #[serde(default)]
    pub unpushed_files: Vec<ChangedFile>,
}

#[derive(Debug, Clone)]
pub struct GitCommitEntry {
    pub repo_name: String,
    pub repo_path: PathBuf,
    pub hash: String,
    pub short_hash: String,
    pub refs: String,
    pub subject: String,
    pub author: String,
    pub rel_time: String,
    pub timestamp: i64,
}

#[derive(Debug, Clone)]
pub struct GitRepoOpOutcome {
    pub repo_name: String,
    pub success: bool,
    pub has_conflict: bool,
    pub summary: String,
    pub raw_output: String,
    pub base_sync_items: Vec<BaseBranchSyncItem>,
}

/// 已记录基线分支在一次拉取中的快进结果。单条跳过不代表整次拉取失败。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseBranchSyncStatus {
    SkippedNoRemote,
    SkippedNoLocal,
    AlreadyUpToDate,
    SkippedDirtyOrInProgress,
    FastForwarded,
    SkippedAhead,
    SkippedDiverged,
}

/// 一条基线分支的同步明细，供调用方写入拉取报告。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseBranchSyncItem {
    pub branch: String,
    pub status: BaseBranchSyncStatus,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    Context,
    Insert,
    Delete,
}

#[derive(Debug, Clone)]
pub struct DiffLine {
    pub old_line: Option<usize>,
    pub new_line: Option<usize>,
    pub kind: DiffLineKind,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct FileDiff {
    pub repo_name: String,
    pub rel_path: String,
    pub lines: Vec<DiffLine>,
}

/// 工作区解析后的仓库目标元信息（含 Worktree 所属源仓库路径）
#[derive(Debug, Clone)]
pub struct WorkspaceRepoTarget {
    pub repo_name: String,
    pub repo_path: PathBuf,
    pub origin_repo_path: PathBuf,
    pub branch: String,
    pub is_worktree: bool,
    pub base_branch: String,
    pub base_ref: String,
}

pub fn resolve_workspace_repo_targets(
    project: &RootProject,
    workspace: &Workspace,
) -> Vec<WorkspaceRepoTarget> {
    let mut targets: Vec<WorkspaceRepoTarget> = Vec::new();
    let resolve_base = |name: &str| -> String {
        project
            .find_repo(name)
            .map(|r| project.resolve_base_branch(r))
            .filter(|b| !b.trim().is_empty())
            .unwrap_or_else(|| "master".to_string())
    };

    match &workspace.kind {
        WorkspaceKind::Physical {
            path,
            worktree_spec: Some(spec),
        } => {
            for r in &spec.mounted_repos {
                let origin_repo_path = if r.origin_repo_path.as_os_str().is_empty() {
                    r.worktree_path.clone()
                } else {
                    r.origin_repo_path.clone()
                };
                let base_ref = r
                    .resolved_base_git_ref()
                    .unwrap_or_else(|| resolve_base(&r.repo_name));
                let base_branch = arbiter_workspace::normalize_branch_short_name(
                    &base_ref,
                    Some(&origin_repo_path),
                );
                targets.push(WorkspaceRepoTarget {
                    repo_name: r.repo_name.clone(),
                    repo_path: r.worktree_path.clone(),
                    origin_repo_path,
                    branch: r.branch.clone(),
                    is_worktree: true,
                    base_branch,
                    base_ref,
                });
            }
            if targets.is_empty() && path.join(".git").exists() {
                let base_ref = resolve_base(&workspace.name);
                let base_branch =
                    arbiter_workspace::normalize_branch_short_name(&base_ref, Some(path));
                targets.push(WorkspaceRepoTarget {
                    repo_name: workspace.name.clone(),
                    repo_path: path.clone(),
                    origin_repo_path: path.clone(),
                    branch: String::new(),
                    is_worktree: true,
                    base_branch,
                    base_ref,
                });
            }
        }
        WorkspaceKind::Physical {
            path,
            worktree_spec: None,
        } => {
            if path.join(".git").exists() {
                let name = path
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| workspace.name.clone());
                let base_ref = resolve_base(&name);
                let base_branch =
                    arbiter_workspace::normalize_branch_short_name(&base_ref, Some(path));
                targets.push(WorkspaceRepoTarget {
                    repo_name: name,
                    repo_path: path.clone(),
                    origin_repo_path: path.clone(),
                    branch: String::new(),
                    is_worktree: false,
                    base_branch,
                    base_ref,
                });
            } else {
                for r in &project.discovered_repos {
                    if r.abs_path.starts_with(path) {
                        let base_ref = project.resolve_base_branch(r);
                        let base_branch = arbiter_workspace::normalize_branch_short_name(
                            &base_ref,
                            Some(&r.abs_path),
                        );
                        targets.push(WorkspaceRepoTarget {
                            repo_name: r.name.clone(),
                            repo_path: r.abs_path.clone(),
                            origin_repo_path: r.abs_path.clone(),
                            branch: String::new(),
                            is_worktree: false,
                            base_branch,
                            base_ref,
                        });
                    }
                }
            }
        }
        WorkspaceKind::Virtual => {
            if !arbiter_workspace::is_home_root(&project.root_path) {
                for r in &project.discovered_repos {
                    let base_ref = project.resolve_base_branch(r);
                    let base_branch = arbiter_workspace::normalize_branch_short_name(
                        &base_ref,
                        Some(&r.abs_path),
                    );
                    targets.push(WorkspaceRepoTarget {
                        repo_name: r.name.clone(),
                        repo_path: r.abs_path.clone(),
                        origin_repo_path: r.abs_path.clone(),
                        branch: String::new(),
                        is_worktree: false,
                        base_branch,
                        base_ref,
                    });
                }
                if targets.is_empty() && project.root_path.join(".git").exists() {
                    let base_ref = resolve_base(&project.name);
                    let base_branch = arbiter_workspace::normalize_branch_short_name(
                        &base_ref,
                        Some(&project.root_path),
                    );
                    targets.push(WorkspaceRepoTarget {
                        repo_name: project.name.clone(),
                        repo_path: project.root_path.clone(),
                        origin_repo_path: project.root_path.clone(),
                        branch: String::new(),
                        is_worktree: false,
                        base_branch,
                        base_ref,
                    });
                }
            }
        }
    }
    targets
}

/// 扫描单个仓库完整 Git 状态（供后台异步刷新单仓或 MainDirect 需求总仓使用）
pub fn scan_single_repo_status(
    repo_dir: &Path,
    repo_name: &str,
    is_spec_hub: bool,
) -> Result<RepoGitStatus> {
    let _ = is_spec_hub;
    let is_worktree = repo_dir.join(".git").is_file();
    collect_single_repo_status(
        repo_name.to_string(),
        repo_dir.to_path_buf(),
        String::new(),
        is_worktree,
        String::new(),
        String::new(),
    )
}

fn collect_single_repo_status(
    name: String,
    dir: PathBuf,
    fallback_branch: String,
    is_wt: bool,
    base_branch: String,
    base_ref: String,
) -> Result<RepoGitStatus> {
    let git_entry = dir.join(".git");
    if fs::symlink_metadata(&git_entry).is_err() {
        bail!("Git 元数据缺失: {}", dir.display());
    }
    let branch = if dir.exists() {
        current_branch(&dir)
    } else {
        fallback_branch
    };
    let files = scan_repo_status(&dir)?;
    let (ahead, behind) = ahead_behind_counts(&dir);
    let unpushed_files = if ahead > 0 {
        list_unpushed_files(&dir)
    } else {
        Vec::new()
    };
    let merging = is_merging(&dir);
    let stash_count = count_stashes(&dir);
    Ok(RepoGitStatus {
        repo_name: name,
        repo_path: dir,
        is_worktree: is_wt,
        branch,
        base_branch,
        base_ref,
        ahead,
        behind,
        merging,
        stash_count,
        files,
        unpushed_files,
    })
}

/// 收集当前工作区涉及的所有 Git 仓库完整状态（多子仓并行采集，冲突与脏仓排在最前）
pub fn collect_workspace_git_statuses(
    project: &RootProject,
    workspace: &Workspace,
) -> Result<Vec<RepoGitStatus>> {
    let targets = resolve_workspace_repo_targets(project, workspace);
    let mut statuses = if targets.len() <= 1 {
        let mut list = Vec::with_capacity(targets.len());
        for t in targets {
            if let Ok(status) = collect_single_repo_status(
                t.repo_name,
                t.repo_path,
                t.branch,
                t.is_worktree,
                t.base_branch,
                t.base_ref,
            ) {
                list.push(status);
            }
        }
        list
    } else {
        let workers = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(8)
            .clamp(8, 16)
            .min(targets.len());
        let chunk_size = targets.len().div_ceil(workers);
        let mut results: Vec<RepoGitStatus> = Vec::with_capacity(targets.len());
        let mut first_err: Option<anyhow::Error> = None;
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(workers);
            for chunk in targets.chunks(chunk_size) {
                handles.push(scope.spawn(move || {
                    let mut local = Vec::with_capacity(chunk.len());
                    for t in chunk {
                        if let Ok(status) = collect_single_repo_status(
                            t.repo_name.clone(),
                            t.repo_path.clone(),
                            t.branch.clone(),
                            t.is_worktree,
                            t.base_branch.clone(),
                            t.base_ref.clone(),
                        ) {
                            local.push(status);
                        }
                    }
                    Ok::<Vec<RepoGitStatus>, anyhow::Error>(local)
                }));
            }
            for h in handles {
                match h.join() {
                    Ok(Ok(part)) => results.extend(part),
                    Ok(Err(e)) if first_err.is_none() => first_err = Some(e),
                    _ => {}
                }
            }
        });
        if let Some(err) = first_err {
            return Err(err);
        }
        results
    };

    statuses.sort_by(|a, b| {
        let rank_a = (a.merging, !a.files.is_empty(), a.ahead > 0 || a.behind > 0);
        let rank_b = (b.merging, !b.files.is_empty(), b.ahead > 0 || b.behind > 0);
        rank_b
            .cmp(&rank_a)
            .then_with(|| a.repo_name.cmp(&b.repo_name))
    });
    Ok(statuses)
}

/// 从已收集的仓库状态直接提取存在未提交变更的 Diff 分组（避免重复扫描 Git）
pub fn diffs_from_statuses(statuses: &[RepoGitStatus]) -> Vec<RepoDiffGroup> {
    statuses
        .iter()
        .filter(|s| !s.files.is_empty())
        .map(|s| RepoDiffGroup {
            repo_name: s.repo_name.clone(),
            repo_path: s.repo_path.clone(),
            branch: s.branch.clone(),
            files: s.files.clone(),
        })
        .collect()
}

/// 收集当前工作区涉及的所有存在未提交变更的 Git 仓库（按子仓库分组）
pub fn collect_workspace_diffs(
    project: &RootProject,
    workspace: &Workspace,
) -> Result<Vec<RepoDiffGroup>> {
    let statuses = collect_workspace_git_statuses(project, workspace)?;
    Ok(diffs_from_statuses(&statuses))
}

pub(crate) fn run_git_raw_with_env(
    repo_dir: &Path,
    args: &[&str],
    extra_env: &[(&str, &OsStr)],
) -> std::io::Result<std::process::Output> {
    let mut cmd = Command::new("git");
    cmd.arg("-c")
        .arg("core.quotepath=false")
        .arg("-C")
        .arg(repo_dir);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.args(args).output()
}

pub(crate) fn run_git_raw_with_index(
    repo_dir: &Path,
    index_path: Option<&Path>,
    args: &[&str],
) -> std::io::Result<std::process::Output> {
    match index_path {
        Some(idx) => run_git_raw_with_env(repo_dir, args, &[("GIT_INDEX_FILE", idx.as_os_str())]),
        None => run_git_raw_with_env(repo_dir, args, &[]),
    }
}

pub(crate) fn run_git_readonly_isolated(
    repo_dir: &Path,
    args: &[&str],
    extra_env: &[(&str, &OsStr)],
) -> std::io::Result<std::process::Output> {
    let mut cmd = Command::new("git");
    cmd.env("GIT_OPTIONAL_LOCKS", "0");
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.arg("--no-optional-locks")
        .arg("-c")
        .arg("core.fsmonitor=false")
        .arg("-c")
        .arg("core.untrackedCache=false")
        .arg("-c")
        .arg("core.hooksPath=/dev/null")
        .arg("-c")
        .arg("diff.external=")
        .arg("-c")
        .arg("core.quotepath=false")
        .arg("-C")
        .arg(repo_dir)
        .args(args);
    cmd.output()
}

fn run_git_with_isolation(
    repo_dir: &Path,
    args: &[&str],
    extra_env: &[(&str, &OsStr)],
    force_readonly: bool,
) -> std::io::Result<std::process::Output> {
    if force_readonly {
        run_git_readonly_isolated(repo_dir, args, extra_env)
    } else {
        run_git_raw_with_env(repo_dir, args, extra_env)
    }
}

pub(crate) fn run_git_raw(repo_dir: &Path, args: &[&str]) -> std::io::Result<std::process::Output> {
    run_git_raw_with_index(repo_dir, None, args)
}

pub(crate) fn combine_output(out: &std::process::Output) -> String {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
        (true, true) => String::new(),
        (false, true) => stdout.trim().to_string(),
        (true, false) => stderr.trim().to_string(),
        (false, false) => format!("{}\n{}", stdout.trim(), stderr.trim()),
    }
}

pub(crate) fn first_line_or(text: &str, fallback: &str) -> String {
    text.lines()
        .find(|l| !l.trim().is_empty())
        .map(|l| l.trim().to_string())
        .unwrap_or_else(|| fallback.to_string())
}

/// 判断仓库是否配置了至少一个远端（优先复用 `list_repo_remotes` 兼容非 `origin` 远端名）
pub fn has_origin_remote(repo_dir: &Path) -> bool {
    list_repo_remotes(repo_dir).is_ok_and(|remotes| !remotes.is_empty())
}

/// 判断当前分支是否配置了上游跟踪分支（`@{upstream}`）
pub fn has_upstream(repo_dir: &Path) -> bool {
    run_git_raw(
        repo_dir,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    )
    .is_ok_and(|o| o.status.success())
}

/// 获取 `HEAD` 短哈希（无 `HEAD` 或非仓库返回 `None`）
pub fn head_short_sha(repo_dir: &Path) -> Option<String> {
    let out = run_git_raw(repo_dir, &["rev-parse", "--short", "HEAD"]).ok()?;
    if !out.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if sha.is_empty() { None } else { Some(sha) }
}

fn commit_ref_exists(repo_dir: &Path, git_ref: &str) -> bool {
    run_git_raw(
        repo_dir,
        &["rev-parse", "--verify", "--quiet", &format!("{git_ref}^{{commit}}")],
    )
    .is_ok_and(|o| o.status.success())
}

fn resolve_unpushed_fallback_base_ref(repo_dir: &Path, base_ref: &str) -> Option<String> {
    let base = base_ref.trim();
    if base.is_empty() || base.starts_with('-') {
        return None;
    }
    if base.starts_with("refs/") {
        commit_ref_exists(repo_dir, base).then(|| base.to_string())
    } else if commit_ref_exists(repo_dir, base) {
        Some(base.to_string())
    } else {
        let origin_ref = format!("refs/remotes/origin/{base}");
        if commit_ref_exists(repo_dir, &origin_ref) {
            Some(origin_ref)
        } else {
            let mut matched: Vec<String> = Vec::new();
            if let Ok(remotes) = list_repo_remotes(repo_dir) {
                for remote in remotes {
                    if remote == "origin" {
                        continue;
                    }
                    let candidate = format!("refs/remotes/{remote}/{base}");
                    if commit_ref_exists(repo_dir, &candidate) {
                        matched.push(candidate);
                    }
                }
            }
            if matched.len() == 1 {
                matched.into_iter().next()
            } else {
                None
            }
        }
    }
}

/// 无 `@{upstream}` 时以 `<base_ref>..HEAD` 回退统计未推送本地提交数
pub fn count_unpushed_commits_fallback(repo_dir: &Path, base_ref: &str) -> usize {
    if has_upstream(repo_dir) {
        return 0;
    }
    let Some(resolved_base) = resolve_unpushed_fallback_base_ref(repo_dir, base_ref) else {
        return 0;
    };
    let range = format!("{resolved_base}..HEAD");
    let Ok(out) = run_git_raw(repo_dir, &["rev-list", "--count", &range]) else {
        return 0;
    };
    if !out.status.success() {
        return 0;
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<usize>()
        .unwrap_or(0)
}

/// 列出待推送本地提交涉及的变更文件（优先 `@{u}..HEAD`，无上游时使用 `<resolved_base>..HEAD`）
pub fn list_unpushed_commit_files(repo_dir: &Path, fallback_base_ref: Option<&str>) -> Vec<String> {
    let range = if has_upstream(repo_dir) {
        Some("@{u}..HEAD".to_string())
    } else {
        fallback_base_ref
            .and_then(|b| resolve_unpushed_fallback_base_ref(repo_dir, b))
            .map(|resolved| format!("{resolved}..HEAD"))
    };
    let out = if let Some(range) = range {
        run_git_raw(repo_dir, &["log", "--format=", "--name-only", &range])
    } else {
        run_git_raw(
            repo_dir,
            &["diff-tree", "--no-commit-id", "--name-only", "-r", "HEAD"],
        )
    };
    let Ok(out) = out else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let path = line.trim();
        if !path.is_empty() && seen.insert(path.to_string()) {
            files.push(path.to_string());
        }
    }
    files
}

/// 列出仓库本地 `refs/heads/openspec-archive/*` 归档分支短名
pub fn list_local_archive_branches(repo_dir: &Path) -> Vec<String> {
    let Ok(out) = run_git_raw(
        repo_dir,
        &[
            "for-each-ref",
            "--format=%(refname:short)",
            "refs/heads/openspec-archive",
        ],
    ) else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|b| b.starts_with("openspec-archive/") && *b != "openspec-archive/")
        .map(str::to_string)
        .collect()
}

pub(crate) fn ref_exists(repo_dir: &Path, full_ref: &str) -> bool {
    run_git_raw(repo_dir, &["show-ref", "--verify", "--quiet", full_ref])
        .is_ok_and(|o| o.status.success())
}

pub(crate) fn is_merging(repo_dir: &Path) -> bool {
    let git_dir = repo_dir.join(".git");
    if git_dir.is_dir() && !git_dir.join("MERGE_HEAD").exists() {
        return false;
    }
    run_git_raw(repo_dir, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])
        .is_ok_and(|o| o.status.success())
}

fn ahead_behind_counts(repo_dir: &Path) -> (usize, usize) {
    let Ok(out) = run_git_raw(
        repo_dir,
        &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
    ) else {
        return (0, 0);
    };
    if !out.status.success() {
        return (0, 0);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut parts = text.split_whitespace();
    let ahead = parts
        .next()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let behind = parts
        .next()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    (ahead, behind)
}

fn list_unpushed_files(repo_dir: &Path) -> Vec<ChangedFile> {
    let out = match run_git_raw(repo_dir, &["diff", "--name-status", "@{upstream}...HEAD"]) {
        Ok(o) if o.status.success() => o,
        _ => match run_git_raw(repo_dir, &["diff", "--name-status", "@{upstream}..HEAD"]) {
            Ok(o) if o.status.success() => o,
            _ => return Vec::new(),
        },
    };
    let mut files = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split('\t').collect();
        if parts.len() < 2 {
            continue;
        }
        let code = parts[0].trim();
        let rel_path = parts.last().copied().unwrap_or("").trim().to_string();
        if rel_path.is_empty() {
            continue;
        }
        let kind = if code.starts_with('A') {
            FileChangeKind::Added
        } else if code.starts_with('D') {
            FileChangeKind::Deleted
        } else if code.starts_with('R') || code.starts_with('C') {
            FileChangeKind::Renamed
        } else {
            FileChangeKind::Modified
        };
        let orig_path = if (code.starts_with('R') || code.starts_with('C')) && parts.len() >= 3 {
            let orig = parts[1].trim();
            (!orig.is_empty()).then(|| orig.to_string())
        } else {
            None
        };
        files.push(ChangedFile {
            rel_path,
            kind,
            orig_path,
        });
    }
    files
}

fn count_stashes(repo_dir: &Path) -> usize {
    let git_dir = repo_dir.join(".git");
    if git_dir.is_dir()
        && !git_dir.join("refs/stash").exists()
        && !fs::read_to_string(git_dir.join("packed-refs"))
            .is_ok_and(|refs| refs.lines().any(|line| line.ends_with(" refs/stash")))
    {
        return 0;
    }
    run_git_raw(repo_dir, &["stash", "list"])
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).lines().count())
        .unwrap_or(0)
}

fn scan_repo_status(repo_dir: &Path) -> Result<Vec<ChangedFile>> {
    let output = run_git_raw(repo_dir, &["status", "--porcelain", "-z", "-uall"])
        .with_context(|| format!("读取 Git 状态失败: {}", repo_dir.display()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!("读取 Git 状态失败: {}: {}", repo_dir.display(), stderr);
    }

    let mut files = Vec::new();
    let mut entries = output.stdout.split(|&b| b == 0);
    while let Some(entry) = entries.next() {
        if entry.len() < 4 {
            continue;
        }
        let xy = std::str::from_utf8(&entry[..2]).unwrap_or("  ");
        let rel_path = String::from_utf8_lossy(&entry[3..]).to_string();
        // `git status -z` 中 R / C 状态在新路径之后会紧跟一条旧路径，保留至 orig_path
        let orig_path = if xy.contains('R') || xy.contains('C') {
            entries
                .next()
                .map(|b| String::from_utf8_lossy(b).to_string())
                .filter(|s| !s.is_empty())
        } else {
            None
        };

        let kind = if matches!(xy, "UU" | "AA" | "DD" | "AU" | "UA" | "DU" | "UD") {
            FileChangeKind::Conflicted
        } else if xy == "??" {
            FileChangeKind::Untracked
        } else if xy.contains('R') || xy.contains('C') {
            FileChangeKind::Renamed
        } else if xy.contains('D') {
            FileChangeKind::Deleted
        } else if xy.contains('A') {
            FileChangeKind::Added
        } else {
            FileChangeKind::Modified
        };

        files.push(ChangedFile {
            rel_path,
            kind,
            orig_path,
        });
    }
    Ok(files)
}

fn git_config_get_single(repo_dir: &Path, key: &str) -> Option<String> {
    let out = run_git_raw(repo_dir, &["config", "--get", key]).ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn git_config_get_all(repo_dir: &Path, key: &str) -> Option<Vec<String>> {
    let out = run_git_raw(repo_dir, &["config", "--get-all", key]).ok()?;
    if !out.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect(),
    )
}

/// 仅读取仓库本地配置全值，用于本地写入快照、校验与回滚，避免把 global/system
/// 继承值误当成原值写回本地配置。
fn git_config_get_local_all(repo_dir: &Path, key: &str) -> Option<Vec<String>> {
    let out = run_git_raw(repo_dir, &["config", "--local", "--get-all", key]).ok()?;
    if !out.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect(),
    )
}

fn verify_effective_branch_upstream(
    repo_dir: &Path,
    branch: &str,
    expected_remote: Option<&str>,
) -> Result<(), String> {
    let remote_key = format!("branch.{branch}.remote");
    let merge_key = format!("branch.{branch}.merge");
    let effective_remote = git_config_get_single(repo_dir, &remote_key);
    let effective_merges = git_config_get_all(repo_dir, &merge_key).unwrap_or_default();
    if effective_remote.as_deref() == Some(".") {
        return Err(format!("{remote_key} 实际生效值仍为 '.'"));
    }
    if let Some(expected) = expected_remote
        && effective_remote.as_deref() != Some(expected)
    {
        return Err(format!(
            "{remote_key} 实际生效值 {:?} 与目标远端 {expected:?} 不一致",
            effective_remote
        ));
    }
    let mismatched: Vec<&str> = effective_merges
        .iter()
        .map(|raw| {
            let trimmed = raw.trim();
            trimmed.strip_prefix("refs/heads/").unwrap_or(trimmed)
        })
        .filter(|short| !short.is_empty() && *short != branch)
        .collect();
    if !mismatched.is_empty() || effective_merges.is_empty() {
        return Err(format!(
            "{merge_key} 实际生效值仍含异名或为空: {effective_merges:?}"
        ));
    }
    let resolved_short = resolved_upstream_short_checked(repo_dir)?;
    if resolved_short != branch {
        return Err(format!("@{{u}} 实际仍指向 {resolved_short}，期望 {branch}"));
    }
    Ok(())
}

fn git_config_run_checked(repo_dir: &Path, args: &[&str], action: &str) -> Result<(), String> {
    match run_git_raw(repo_dir, args) {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let raw = combine_output(&out);
            let detail = if raw.is_empty() {
                format!("退出码 {}", out.status)
            } else {
                raw
            };
            Err(format!("{action}失败: {detail}"))
        }
        Err(err) => Err(format!("{action}启动失败: {err}")),
    }
}

fn git_config_unset_all_checked(repo_dir: &Path, key: &str) -> Result<(), String> {
    match run_git_raw(repo_dir, &["config", "--local", "--unset-all", key]) {
        Ok(out) if out.status.success() || out.status.code() == Some(5) => Ok(()),
        Ok(out) => {
            let raw = combine_output(&out);
            let detail = if raw.is_empty() {
                format!("退出码 {}", out.status)
            } else {
                raw
            };
            Err(format!("清理 {key} 失败: {detail}"))
        }
        Err(err) => Err(format!("清理 {key} 启动失败: {err}")),
    }
}

fn restore_config_key_all_values(
    repo_dir: &Path,
    key: &str,
    values: &[String],
) -> Result<(), String> {
    if values.is_empty() {
        git_config_unset_all_checked(repo_dir, key)?;
    } else {
        git_config_run_checked(
            repo_dir,
            &["config", "--local", "--replace-all", key, &values[0]],
            &format!("恢复 {key}"),
        )?;
        for value in &values[1..] {
            git_config_run_checked(
                repo_dir,
                &["config", "--local", "--add", key, value],
                &format!("恢复 {key}"),
            )?;
        }
    }
    let actual = git_config_get_local_all(repo_dir, key).unwrap_or_default();
    if actual != values {
        return Err(format!(
            "恢复 {key} 校验不一致: 期望 {values:?}，实际 {actual:?}"
        ));
    }
    Ok(())
}

fn restore_branch_upstream_binding(
    repo_dir: &Path,
    branch: &str,
    original_remotes: &[String],
    original_merges: &[String],
) -> Result<(), String> {
    let remote_key = format!("branch.{branch}.remote");
    let merge_key = format!("branch.{branch}.merge");
    let current_remotes = git_config_get_local_all(repo_dir, &remote_key).unwrap_or_default();
    let current_merges = git_config_get_local_all(repo_dir, &merge_key).unwrap_or_default();
    if current_remotes == original_remotes && current_merges == original_merges {
        return Ok(());
    }
    restore_config_key_all_values(repo_dir, &remote_key, original_remotes)?;
    restore_config_key_all_values(repo_dir, &merge_key, original_merges)?;
    Ok(())
}

fn update_branch_upstream_binding(
    repo_dir: &Path,
    branch: &str,
    target_remote: &str,
    original_remotes: &[String],
    original_merges: &[String],
) -> Result<(), String> {
    let remote_key = format!("branch.{branch}.remote");
    let merge_key = format!("branch.{branch}.merge");
    let target_merge = format!("refs/heads/{branch}");
    let current_remotes = git_config_get_local_all(repo_dir, &remote_key).unwrap_or_default();
    let current_merges = git_config_get_local_all(repo_dir, &merge_key).unwrap_or_default();
    let desired_remotes = vec![target_remote.to_string()];
    let desired_merges = vec![target_merge.clone()];
    let apply_result = (|| -> Result<(), String> {
        if current_remotes != desired_remotes {
            git_config_run_checked(
                repo_dir,
                &["config", "--local", "--replace-all", &remote_key, target_remote],
                "写入上游 remote",
            )?;
        }
        if current_merges != desired_merges {
            git_config_run_checked(
                repo_dir,
                &["config", "--local", "--replace-all", &merge_key, &target_merge],
                "写入上游 merge",
            )?;
        }
        let actual_remotes = git_config_get_local_all(repo_dir, &remote_key).unwrap_or_default();
        let actual_merges = git_config_get_local_all(repo_dir, &merge_key).unwrap_or_default();
        if actual_remotes != desired_remotes || actual_merges != desired_merges {
            return Err(format!(
                "绑定校验不一致: remote={actual_remotes:?} merge={actual_merges:?}"
            ));
        }
        Ok(())
    })();
    if let Err(apply_err) = apply_result {
        return match restore_branch_upstream_binding(
            repo_dir,
            branch,
            original_remotes,
            original_merges,
        ) {
            Ok(()) => Err(format!("{apply_err}（已恢复原上游配置）")),
            Err(restore_err) => Err(format!(
                "{apply_err}；恢复原上游配置失败: {restore_err}"
            )),
        };
    }
    Ok(())
}

/// 校验改绑后 `@{u}` 可解析且与目标分支一致；解析失败必须保留 Git 原始错误并视为绑定未修复
fn resolved_upstream_short_checked(repo_dir: &Path) -> Result<String, String> {
    let out = run_git_raw(
        repo_dir,
        &["rev-parse", "--symbolic-full-name", "@{u}"],
    )
    .map_err(|e| format!("解析目标上游 @{{u}} 启动失败: {e}"))?;
    if !out.status.success() {
        let raw = combine_output(&out);
        let detail = if raw.is_empty() {
            format!("退出码 {}", out.status)
        } else {
            raw
        };
        return Err(format!("解析目标上游 @{{u}} 失败: {detail}"));
    }
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if name.is_empty() {
        return Err("解析目标上游 @{u} 结果为空".to_string());
    }
    let short = arbiter_workspace::normalize_branch_short_name(&name, Some(repo_dir));
    if short.is_empty() {
        return Err(format!("解析目标上游 @{{u}} 结果无法识别: {name}"));
    }
    Ok(short)
}

/// `@{u}` 的完整引用按仓库已知远端拆成短名；`refs/heads/` 后的本地全名保留。
fn resolved_upstream_short(repo_dir: &Path) -> Option<String> {
    let out = run_git_raw(
        repo_dir,
        &["rev-parse", "--symbolic-full-name", "@{u}"],
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if name.is_empty() {
        return None;
    }
    let short = arbiter_workspace::normalize_branch_short_name(&name, Some(repo_dir));
    if short.is_empty() { None } else { Some(short) }
}

pub(crate) fn branch_short_name(name: &str) -> String {
    let short = name.trim();
    if let Some(rest) = short.strip_prefix("refs/heads/") {
        return rest.to_string();
    }
    if let Some(rest) = short.strip_prefix("refs/remotes/origin/") {
        return rest.to_string();
    }
    let rest = short.strip_prefix("refs/remotes/").unwrap_or(short);
    rest.strip_prefix("origin/").unwrap_or(rest).to_string()
}

fn is_git_false(v: &str) -> bool {
    matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "false" | "no" | "0" | "off"
    )
}

fn parse_git_bool_strict(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" | "" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

fn fallback_native_pull(repo_dir: &Path) -> Result<(bool, String)> {
    let out = run_git_raw(repo_dir, &["pull", "--no-edit"])
        .with_context(|| format!("执行 git pull 失败: {}", repo_dir.display()))?;
    Ok((out.status.success(), combine_output(&out)))
}

fn parse_unique_fetch_head_oid(fetch_head_path: &Path) -> Option<String> {
    let content = fs::read_to_string(fetch_head_path).ok()?;
    let mut oids: Vec<String> = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.trim().is_empty() {
            continue;
        }
        let mut parts = trimmed.splitn(3, '\t');
        let oid = parts.next().map(str::trim).unwrap_or("");
        let flag = parts.next().map(str::trim).unwrap_or("");
        if flag == "not-for-merge" {
            continue;
        }
        if oid.len() < 40 || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        oids.push(oid.to_string());
    }
    if oids.len() == 1 {
        oids.pop()
    } else {
        None
    }
}

fn is_git_ancestor(repo_dir: &Path, ancestor: &str, descendant: &str) -> Option<bool> {
    let out = run_git_raw(repo_dir, &["merge-base", "--is-ancestor", ancestor, descendant]).ok()?;
    match out.status.code() {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => None,
    }
}

fn pull_upstream_with_zh_merge_msg(repo_dir: &Path, cur: &str) -> Result<(bool, String)> {
    let cur = cur.trim();
    if cur.is_empty()
        || cur == "HEAD"
        || !run_git_raw(repo_dir, &["rev-parse", "--verify", "--quiet", "HEAD"])
            .is_ok_and(|o| o.status.success())
    {
        return fallback_native_pull(repo_dir);
    }

    // 1. 解析 rebase 有效值（branch.<cur>.rebase 覆盖 pull.rebase）
    let branch_rebase = git_config_get_single(repo_dir, &format!("branch.{cur}.rebase"));
    let pull_rebase = git_config_get_single(repo_dir, "pull.rebase");
    let effective_rebase = branch_rebase.as_deref().or(pull_rebase.as_deref());
    if let Some(val) = effective_rebase
        && !is_git_false(val)
    {
        return fallback_native_pull(repo_dir);
    }
    let rebase_explicit_false = effective_rebase.is_some_and(is_git_false);

    // 2. 解析 pull.squash
    if let Some(val) = git_config_get_single(repo_dir, "pull.squash")
        && !is_git_false(&val)
    {
        return fallback_native_pull(repo_dir);
    }

    // 3. 解析 ff 有效值（pull.ff 严格覆盖 merge.ff）
    let pull_ff = git_config_get_single(repo_dir, "pull.ff");
    let merge_ff = git_config_get_single(repo_dir, "merge.ff");
    let effective_ff = pull_ff.as_deref().or(merge_ff.as_deref());
    if effective_ff
        .map(|v| v.trim().eq_ignore_ascii_case("only"))
        .unwrap_or(false)
    {
        return fallback_native_pull(repo_dir);
    }

    // 4. 保护现代 Git 默认分叉报错决策：未显式允许合并提交则保留原生 git pull --no-edit
    let pull_ff_explicit_non_only = pull_ff
        .as_deref()
        .is_some_and(|v| !v.trim().eq_ignore_ascii_case("only") && parse_git_bool_strict(v).is_some());
    if !rebase_explicit_false && !pull_ff_explicit_non_only {
        return fallback_native_pull(repo_dir);
    }

    // 5. 校验单一 branch.<cur>.merge 与 branch.<cur>.remote
    let Some(merge_refs) = git_config_get_all(repo_dir, &format!("branch.{cur}.merge")) else {
        return fallback_native_pull(repo_dir);
    };
    let Some(remotes) = git_config_get_all(repo_dir, &format!("branch.{cur}.remote")) else {
        return fallback_native_pull(repo_dir);
    };
    if merge_refs.len() != 1 || remotes.len() != 1 {
        return fallback_native_pull(repo_dir);
    }
    let merge_ref = &merge_refs[0];
    let remote = &remotes[0];
    let short_merge = merge_ref.strip_prefix("refs/heads/").unwrap_or(merge_ref);
    let upstream_display = run_git_raw(repo_dir, &["rev-parse", "--abbrev-ref", "@{u}"])
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if remote == "." {
                short_merge.to_string()
            } else {
                format!("{remote}/{short_merge}")
            }
        });

    let git_dir = resolve_git_dir(repo_dir)?;
    let fetch_out = run_git_raw(repo_dir, &["fetch"])
        .with_context(|| format!("执行 git fetch 失败: {}", repo_dir.display()))?;
    let fetch_raw = combine_output(&fetch_out);
    if !fetch_out.status.success() {
        return Ok((false, fetch_raw));
    }

    let Some(fetched_oid) = parse_unique_fetch_head_oid(&git_dir.join("FETCH_HEAD")) else {
        return fallback_native_pull(repo_dir);
    };

    let pull_autostash = git_config_get_single(repo_dir, "pull.autoStash");
    let merge_autostash = git_config_get_single(repo_dir, "merge.autoStash");
    let auto_stash = pull_autostash
        .as_deref()
        .or(merge_autostash.as_deref())
        .and_then(parse_git_bool_strict);
    let autostash_flag = match auto_stash {
        Some(true) => Some("--autostash"),
        Some(false) => Some("--no-autostash"),
        None => None,
    };

    let ff_is_false = effective_ff.is_some_and(is_git_false);

    if is_git_ancestor(repo_dir, &fetched_oid, "HEAD") == Some(true) {
        let mut msg = fetch_raw;
        if !msg.is_empty() {
            msg.push('\n');
        }
        msg.push_str("Already up to date.");
        return Ok((true, msg));
    }

    let merge_out = if !ff_is_false && is_git_ancestor(repo_dir, "HEAD", &fetched_oid) == Some(true) {
        let mut args = vec!["merge", "--ff-only"];
        if let Some(flag) = autostash_flag {
            args.push(flag);
        }
        args.push(&fetched_oid);
        run_git_raw(repo_dir, &args)
            .with_context(|| format!("执行 git merge --ff-only 失败: {}", repo_dir.display()))?
    } else {
        let merge_msg = format!("chore(合并): 拉取并合并 {upstream_display} 至 {cur}");
        let mut args = vec!["merge", "--no-edit"];
        if ff_is_false {
            args.push("--no-ff");
        }
        if let Some(flag) = autostash_flag {
            args.push(flag);
        }
        args.push("-m");
        args.push(&merge_msg);
        args.push(&fetched_oid);
        run_git_raw(repo_dir, &args)
            .with_context(|| format!("执行 git merge 失败: {}", repo_dir.display()))?
    };

    let merge_raw = combine_output(&merge_out);
    let full_raw = match (fetch_raw.is_empty(), merge_raw.is_empty()) {
        (true, true) => String::new(),
        (false, true) => fetch_raw,
        (true, false) => merge_raw,
        (false, false) => format!("{fetch_raw}\n{merge_raw}"),
    };
    Ok((merge_out.status.success(), full_raw))
}

fn append_git_output(buf: &mut String, out: &std::process::Output) {
    let text = combine_output(out);
    if text.is_empty() {
        return;
    }
    if !buf.is_empty() {
        buf.push('\n');
    }
    buf.push_str(&text);
}

/// 一键拉取当前仓库代码（优先使用 upstream；无 upstream 时自动 fetch 并尝试合并 origin/<当前分支>）。
/// 等价于已记录基线为空且不同步基线。
pub fn pull_repo(repo_dir: &Path, repo_name: &str) -> GitRepoOpOutcome {
    pull_repo_with_recorded_bases_opts(repo_dir, repo_name, &[], false)
}

/// 拉取当前分支，并快进 `recorded_bases` 中的已记录基线。
pub fn pull_repo_with_recorded_bases(
    repo_dir: &Path,
    repo_name: &str,
    recorded_bases: &[String],
) -> GitRepoOpOutcome {
    pull_repo_with_recorded_bases_opts(repo_dir, repo_name, recorded_bases, true)
}

/// 拉取当前分支。`sync_recorded_bases` 为真时执行阶段三基线快进；阶段二始终用完整 `recorded_bases` 做防误合并。
pub fn pull_repo_with_recorded_bases_opts(
    repo_dir: &Path,
    repo_name: &str,
    recorded_bases: &[String],
    sync_recorded_bases: bool,
) -> GitRepoOpOutcome {
    if !merge::repo_root_owned(repo_dir) {
        return GitRepoOpOutcome {
            repo_name: repo_name.to_string(),
            success: false,
            has_conflict: false,
            summary: "无法确认目标仓库根目录，已停止拉取".to_string(),
            raw_output: String::new(),
            base_sync_items: Vec::new(),
        };
    }
    let cur = current_branch(repo_dir);
    // 阶段零：fetch 前快照 git pull 会读到的有效配置。--local 与单个 @{u} 看不到 GIT_CONFIG_* 追加的 merge。
    let configured_remotes =
        git_config_get_all(repo_dir, &format!("branch.{cur}.remote")).unwrap_or_default();
    let configured_merges =
        git_config_get_all(repo_dir, &format!("branch.{cur}.merge")).unwrap_or_default();
    let had_configured_upstream = has_upstream(repo_dir)
        || (configured_remotes.iter().any(|remote| !remote.is_empty())
            && !configured_merges.is_empty());
    let mut origin_fetch_ok = false;

    let finish = |mut outcome: GitRepoOpOutcome, allow_base_write: bool| -> GitRepoOpOutcome {
        if sync_recorded_bases && allow_base_write {
            outcome.base_sync_items =
                merge::sync_recorded_base_branches(repo_dir, recorded_bases, &cur);
        }
        outcome
    };

    let remotes = list_repo_remotes(repo_dir).unwrap_or_default();
    if remotes.is_empty() && !had_configured_upstream {
        return finish(
            GitRepoOpOutcome {
                repo_name: repo_name.to_string(),
                success: true,
                has_conflict: false,
                summary: "无 origin 远程仓库，已跳过".to_string(),
                raw_output: String::new(),
                base_sync_items: Vec::new(),
            },
            false,
        );
    }

    let mut fetch_raw = String::new();
    let has_origin = remotes.iter().any(|remote| remote == "origin");
    // 无 origin 且未配置上游时仍执行一次 fetch origin，保留原先失败语义。
    if has_origin || !had_configured_upstream {
        match run_git_raw(repo_dir, &["fetch", "origin", "--prune"]) {
            Ok(out) => {
                append_git_output(&mut fetch_raw, &out);
                if !out.status.success() {
                    let summary = first_line_or(&fetch_raw, "git fetch 失败");
                    return finish(
                        GitRepoOpOutcome {
                            repo_name: repo_name.to_string(),
                            success: false,
                            has_conflict: false,
                            summary,
                            raw_output: fetch_raw,
                            base_sync_items: Vec::new(),
                        },
                        false,
                    );
                }
                if has_origin {
                    origin_fetch_ok = true;
                }
            }
            Err(err) => {
                return finish(
                    GitRepoOpOutcome {
                        repo_name: repo_name.to_string(),
                        success: false,
                        has_conflict: false,
                        summary: format!("执行 git fetch 失败: {err}"),
                        raw_output: format!("{err}"),
                        base_sync_items: Vec::new(),
                    },
                    false,
                );
            }
        }
    }
    let mut fetched_remotes = HashSet::new();
    for remote in &configured_remotes {
        if remote == "origin" || remote == "." || !fetched_remotes.insert(remote.clone()) {
            continue;
        }
        if !remotes.iter().any(|name| name == remote) {
            continue;
        }
        match run_git_raw(repo_dir, &["fetch", remote, "--prune"]) {
            Ok(out) => {
                append_git_output(&mut fetch_raw, &out);
                if !out.status.success() {
                    let summary = first_line_or(&fetch_raw, "git fetch 失败");
                    return finish(
                        GitRepoOpOutcome {
                            repo_name: repo_name.to_string(),
                            success: false,
                            has_conflict: false,
                            summary,
                            raw_output: fetch_raw,
                            base_sync_items: Vec::new(),
                        },
                        false,
                    );
                }
            }
            Err(err) => {
                return finish(
                    GitRepoOpOutcome {
                        repo_name: repo_name.to_string(),
                        success: false,
                        has_conflict: false,
                        summary: format!("执行 git fetch 失败: {err}"),
                        raw_output: format!("{err}"),
                        base_sync_items: Vec::new(),
                    },
                    false,
                );
            }
        }
    }

    let recorded_shorts: HashSet<String> = recorded_bases
        .iter()
        .map(|name| branch_short_name(name))
        .filter(|name| !name.is_empty())
        .collect();
    // 阶段二：配置里的全部 merge，以及 fetch 后解析出的 @{u}，任一非当前分支命中基线就禁止合入。
    let config_hits_base = configured_merges.iter().any(|merge_ref| {
        let short = branch_short_name(merge_ref);
        !short.is_empty() && short != cur && recorded_shorts.contains(&short)
    });
    let upstream_hits_base = resolved_upstream_short(repo_dir)
        .is_some_and(|short| short != cur && recorded_shorts.contains(&short));
    let skip_base_merge = config_hits_base || upstream_hits_base;
    if skip_base_merge {
        return finish(
            GitRepoOpOutcome {
                repo_name: repo_name.to_string(),
                success: true,
                has_conflict: false,
                summary: "已仅抓取远端，跳过将基线合入当前特性分支".to_string(),
                raw_output: fetch_raw,
                base_sync_items: Vec::new(),
            },
            origin_fetch_ok,
        );
    }
    if had_configured_upstream && !has_upstream(repo_dir) {
        let summary = format!("上游不存在，已禁止回退合并 origin/{cur}");
        let raw = if fetch_raw.is_empty() {
            summary.clone()
        } else {
            fetch_raw
        };
        return finish(
            GitRepoOpOutcome {
                repo_name: repo_name.to_string(),
                success: false,
                has_conflict: false,
                summary,
                raw_output: raw,
                base_sync_items: Vec::new(),
            },
            origin_fetch_ok,
        );
    }

    if has_upstream(repo_dir) {
        return finish(
            match pull_upstream_with_zh_merge_msg(repo_dir, &cur) {
                Ok((ok, raw)) => GitRepoOpOutcome {
                    repo_name: repo_name.to_string(),
                    success: ok,
                    has_conflict: is_merging(repo_dir),
                    summary: first_line_or(&raw, if ok { "已拉取最新" } else { "pull 失败" }),
                    raw_output: raw,
                    base_sync_items: Vec::new(),
                },
                Err(err) => GitRepoOpOutcome {
                    repo_name: repo_name.to_string(),
                    success: false,
                    has_conflict: false,
                    summary: format!("执行 git pull 失败: {err}"),
                    raw_output: format!("{err}"),
                    base_sync_items: Vec::new(),
                },
            },
            origin_fetch_ok,
        );
    }

    let remote_branch = format!("origin/{cur}");
    let remote_ref = format!("refs/remotes/{remote_branch}");
    if !ref_exists(repo_dir, &remote_ref) {
        return finish(
            GitRepoOpOutcome {
                repo_name: repo_name.to_string(),
                success: true,
                has_conflict: false,
                summary: format!("已完成 fetch（当前分支 {cur} 暂无 upstream）"),
                raw_output: fetch_raw,
                base_sync_items: Vec::new(),
            },
            origin_fetch_ok,
        );
    }

    let merge_msg = format!("chore(合并): 拉取并合并 {remote_branch} 至 {cur}");
    match run_git_raw(
        repo_dir,
        &["merge", "--no-edit", "-m", &merge_msg, &remote_branch],
    ) {
        Ok(merge_out) => {
            let merge_raw = combine_output(&merge_out);
            if !merge_raw.is_empty() {
                if !fetch_raw.is_empty() {
                    fetch_raw.push('\n');
                }
                fetch_raw.push_str(&merge_raw);
            }
            let ok = merge_out.status.success();
            finish(
                GitRepoOpOutcome {
                    repo_name: repo_name.to_string(),
                    success: ok,
                    has_conflict: is_merging(repo_dir),
                    summary: first_line_or(
                        &fetch_raw,
                        if ok {
                            "已 fetch 并合并远端同名分支"
                        } else {
                            "合并远端分支失败"
                        },
                    ),
                    raw_output: fetch_raw,
                    base_sync_items: Vec::new(),
                },
                origin_fetch_ok,
            )
        }
        Err(err) => finish(
            GitRepoOpOutcome {
                repo_name: repo_name.to_string(),
                success: false,
                has_conflict: false,
                summary: format!("合并 {remote_branch} 失败: {err}"),
                raw_output: format!("{err}"),
                base_sync_items: Vec::new(),
            },
            origin_fetch_ok,
        ),
    }
}


/// 推送当前分支（无 upstream 时自动 git push -u origin HEAD；异名或本地 `.` 污染上游时拒走裸 push 并自愈）
pub fn push_repo(repo_dir: &Path, repo_name: &str) -> GitRepoOpOutcome {
    let cur = current_branch(repo_dir);
    let upstream_exists = has_upstream(repo_dir);
    let remote_key = format!("branch.{cur}.remote");
    let merge_key = format!("branch.{cur}.merge");
    let (effective_remote, configured_remotes, configured_merges, original_remotes, original_merges) =
        if cur.is_empty() || cur == "HEAD" {
            (None, Vec::new(), Vec::new(), Vec::new(), Vec::new())
        } else {
            (
                // 目标远端与是否本地 `.` 的判断必须按 Git 实际生效单值（--get 取最后生效值/作用域覆盖结果），
                // 不能被本地同名配置遮蔽。
                git_config_get_single(repo_dir, &remote_key),
                // 跨作用域读取全部 remote/merge 值用于污染决策，避免本地同名值遮蔽外层追加的异名 merge。
                git_config_get_all(repo_dir, &remote_key).unwrap_or_default(),
                git_config_get_all(repo_dir, &merge_key).unwrap_or_default(),
                // 本地写入/回滚快照只取 --local，避免把 global/system 继承值落地到本地。
                git_config_get_local_all(repo_dir, &remote_key).unwrap_or_default(),
                git_config_get_local_all(repo_dir, &merge_key).unwrap_or_default(),
            )
        };
    let configured_merge_short = |raw: &str| -> String {
        let trimmed = raw.trim();
        trimmed
            .strip_prefix("refs/heads/")
            .unwrap_or(trimmed)
            .to_string()
    };
    let has_dot_remote = effective_remote.as_deref() == Some(".");
    let has_mismatched_merge = configured_merges
        .iter()
        .any(|merge| configured_merge_short(merge) != cur);
    let resolved_short = resolved_upstream_short(repo_dir);
    let has_mismatched_resolved = resolved_short.as_deref().is_some_and(|short| short != cur);
    let has_configured_upstream = !configured_remotes.is_empty() && !configured_merges.is_empty();
    let polluted_upstream = !cur.is_empty()
        && cur != "HEAD"
        && (upstream_exists || has_configured_upstream)
        && (has_dot_remote || has_mismatched_merge || has_mismatched_resolved);

    let target_remote = if polluted_upstream {
        let remotes = list_repo_remotes(repo_dir).unwrap_or_default();
        effective_remote
            .as_deref()
            .map(str::trim)
            .filter(|remote| {
                !remote.is_empty()
                    && *remote != "."
                    && remotes.iter().any(|name| name.as_str() == *remote)
            })
            .map(ToString::to_string)
            .or_else(|| {
                // 生效目标不可用（如 "." 或无效远端）时，仅唯一远端可无歧义兜底；
                // 多远端无法确认目标则拒绝推送，绝不盲选 origin 或第一个远端。
                if remotes.len() == 1 {
                    remotes.first().cloned()
                } else {
                    None
                }
            })
    } else {
        None
    };

    if polluted_upstream
        && let Some(remote) = target_remote.as_deref()
    {
        // 先按原始配置选定的目标远端显式推送同名分支，推送前不清理上游配置：
        // 若推送失败（断网、非快进等），原 remote 与全部 merge 值原样保留，
        // 重试仍按原配置选中同一目标远端，不会退化为无上游分支而误推 origin。
        let refspec = format!("HEAD:refs/heads/{cur}");
        let out = run_git_raw(repo_dir, &["push", remote, &refspec]);
        let push_succeeded = out.as_ref().is_ok_and(|o| o.status.success());
        if push_succeeded {
            // 推送成功后校验并原子更新本地绑定；任一步失败则恢复原 remote 与全部 merge 值。
            let binding_result = match update_branch_upstream_binding(
                repo_dir,
                &cur,
                remote,
                &original_remotes,
                &original_merges,
            ) {
                Ok(()) => match verify_effective_branch_upstream(repo_dir, &cur, Some(remote)) {
                    Ok(()) => Ok(()),
                    Err(verify_err) => {
                        match restore_branch_upstream_binding(
                            repo_dir,
                            &cur,
                            &original_remotes,
                            &original_merges,
                        ) {
                            Ok(()) => Err(format!("{verify_err}（已恢复原上游配置）")),
                            Err(restore_err) => Err(format!(
                                "{verify_err}；恢复原上游配置失败: {restore_err}"
                            )),
                        }
                    }
                },
                Err(update_err) => Err(update_err),
            };
            if let Err(binding_err) = binding_result {
                let mut raw = out
                    .as_ref()
                    .map(combine_output)
                    .unwrap_or_default();
                if !raw.is_empty() {
                    raw.push('\n');
                }
                raw.push_str(&binding_err);
                return GitRepoOpOutcome {
                    repo_name: repo_name.to_string(),
                    success: false,
                    has_conflict: false,
                    summary: format!(
                        "已成功推送远端 {remote}，但实际生效上游绑定仍被外层配置污染或更新失败（未修复）: {binding_err}"
                    ),
                    raw_output: raw,
                    base_sync_items: Vec::new(),
                };
            }
        }
        return push_repo_outcome(repo_name, out);
    }
    if polluted_upstream {
        return GitRepoOpOutcome {
            repo_name: repo_name.to_string(),
            success: false,
            has_conflict: false,
            summary: "当前分支存在异名或本地上游污染且未找到可用远端，已拒绝裸 push".to_string(),
            raw_output: String::new(),
            base_sync_items: Vec::new(),
        };
    }

    let args: &[&str] = if upstream_exists {
        &["push"]
    } else {
        &["push", "-u", "origin", "HEAD"]
    };
    let out = run_git_raw(repo_dir, args);
    push_repo_outcome(repo_name, out)
}

fn push_repo_outcome(
    repo_name: &str,
    run_result: std::io::Result<std::process::Output>,
) -> GitRepoOpOutcome {
    match run_result {
        Ok(out) => {
            let raw = combine_output(&out);
            let ok = out.status.success();
            GitRepoOpOutcome {
                repo_name: repo_name.to_string(),
                success: ok,
                has_conflict: false,
                summary: first_line_or(&raw, if ok { "推送成功" } else { "push 失败" }),
                raw_output: raw,
                base_sync_items: Vec::new(),
            }
        }
        Err(e) => GitRepoOpOutcome {
            repo_name: repo_name.to_string(),
            success: false,
            has_conflict: false,
            summary: format!("执行 git push 失败: {e}"),
            raw_output: format!("{e}"),
            base_sync_items: Vec::new(),
        },
    }
}

/// 合并前先将当前分支与被合并的源分支都拉取到最新版本，再将最新源分支合并入当前分支
pub fn merge_into_current_branch(
    repo_dir: &Path,
    repo_name: &str,
    source_branch: &str,
) -> GitRepoOpOutcome {
    let src = source_branch.trim();
    if src.is_empty() {
        return GitRepoOpOutcome {
            repo_name: repo_name.to_string(),
            success: false,
            has_conflict: false,
            summary: "源分支名不能为空".to_string(),
            raw_output: String::new(),
            base_sync_items: Vec::new(),
        };
    }

    let explicit_remote = src.starts_with("origin/");
    let bare = src.strip_prefix("origin/").unwrap_or(src);
    let cur = current_branch(repo_dir);
    if !explicit_remote && cur == bare {
        return GitRepoOpOutcome {
            repo_name: repo_name.to_string(),
            success: true,
            has_conflict: false,
            summary: format!("当前已在分支 {cur}，无需自合并"),
            raw_output: String::new(),
            base_sync_items: Vec::new(),
        };
    }

    let mut raw_parts = Vec::new();
    let has_remote = has_origin_remote(repo_dir);

    // 1. 拉取当前分支到最新版本
    if has_remote && !cur.is_empty() && cur != "HEAD" {
        if let Ok(f_cur) = run_git_raw(repo_dir, &["fetch", "origin", &cur]) {
            let txt = combine_output(&f_cur);
            if !txt.is_empty() {
                raw_parts.push(txt);
            }
        }
    }

    if has_upstream(repo_dir) {
        match pull_upstream_with_zh_merge_msg(repo_dir, &cur) {
            Ok((ok, p_raw)) => {
                if !p_raw.is_empty() {
                    raw_parts.push(p_raw);
                }
                if !ok {
                    let full_raw = raw_parts.join("\n");
                    let conflict = is_merging(repo_dir);
                    return GitRepoOpOutcome {
                        repo_name: repo_name.to_string(),
                        success: false,
                        has_conflict: conflict,
                        summary: first_line_or(
                            &full_raw,
                            &format!("拉取当前分支 {cur} 失败或发生冲突"),
                        ),
                        raw_output: full_raw,
                        base_sync_items: Vec::new(),
                    };
                }
            }
            Err(e) => {
                return GitRepoOpOutcome {
                    repo_name: repo_name.to_string(),
                    success: false,
                    has_conflict: false,
                    summary: format!("拉取当前分支 {cur} 失败: {e}"),
                    raw_output: raw_parts.join("\n"),
                    base_sync_items: Vec::new(),
                };
            }
        }
    } else if has_remote && !cur.is_empty() && cur != "HEAD" {
        let cur_remote = format!("origin/{cur}");
        if ref_exists(repo_dir, &format!("refs/remotes/{cur_remote}")) {
            let merge_msg = format!("chore(合并): 拉取并合并 {cur_remote} 至 {cur}");
            match run_git_raw(
                repo_dir,
                &["merge", "--no-edit", "-m", &merge_msg, &cur_remote],
            ) {
                Ok(m_out) => {
                    let m_raw = combine_output(&m_out);
                    if !m_raw.is_empty() {
                        raw_parts.push(m_raw);
                    }
                    if !m_out.status.success() {
                        let full_raw = raw_parts.join("\n");
                        let conflict = is_merging(repo_dir);
                        return GitRepoOpOutcome {
                            repo_name: repo_name.to_string(),
                            success: false,
                            has_conflict: conflict,
                            summary: first_line_or(
                                &full_raw,
                                &format!("拉取当前分支 {cur} 失败或发生冲突"),
                            ),
                            raw_output: full_raw,
                            base_sync_items: Vec::new(),
                        };
                    }
                }
                Err(e) => {
                    return GitRepoOpOutcome {
                        repo_name: repo_name.to_string(),
                        success: false,
                        has_conflict: false,
                        summary: format!("更新当前分支 {cur} 失败: {e}"),
                        raw_output: raw_parts.join("\n"),
                        base_sync_items: Vec::new(),
                    };
                }
            }
        }
    }

    // 2. 拉取被合并的源分支到最新版本
    if has_remote {
        if let Ok(f_src) = run_git_raw(repo_dir, &["fetch", "origin", bare]) {
            let txt = combine_output(&f_src);
            if !txt.is_empty() {
                raw_parts.push(txt);
            }
        }
    }

    let remote_ref_name = format!("origin/{bare}");
    let has_remote_ref = ref_exists(repo_dir, &format!("refs/remotes/{remote_ref_name}"));
    let has_local_ref = ref_exists(repo_dir, &format!("refs/heads/{bare}"));

    let merge_target = if has_remote_ref {
        remote_ref_name
    } else if has_local_ref {
        bare.to_string()
    } else {
        src.to_string()
    };

    // 3. 将最新源分支合并进当前分支
    let merge_msg = format!("chore(合并): 合并 {merge_target} 至 {cur}");
    match run_git_raw(
        repo_dir,
        &["merge", "--no-edit", "-m", &merge_msg, &merge_target],
    ) {
        Ok(out) => {
            let m_raw = combine_output(&out);
            if !m_raw.is_empty() {
                raw_parts.push(m_raw);
            }
            let full_raw = raw_parts.join("\n");
            let conflict = is_merging(repo_dir);
            let ok = out.status.success();
            let fallback = if conflict {
                format!("合并 {merge_target} 发生冲突，请解决或中止合并")
            } else if ok {
                format!("已拉取最新并合并 {merge_target} -> {cur}")
            } else {
                format!("合并 {merge_target} 失败")
            };
            GitRepoOpOutcome {
                repo_name: repo_name.to_string(),
                success: ok,
                has_conflict: conflict,
                summary: first_line_or(&full_raw, &fallback),
                raw_output: full_raw,
                base_sync_items: Vec::new(),
            }
        }
        Err(e) => GitRepoOpOutcome {
            repo_name: repo_name.to_string(),
            success: false,
            has_conflict: false,
            summary: format!("执行 git merge {merge_target} 失败: {e}"),
            raw_output: raw_parts.join("\n"),
            base_sync_items: Vec::new(),
        },
    }
}

/// 中止进行中的合并
pub fn abort_merge(repo_dir: &Path) -> Result<String> {
    let out = run_git_raw(repo_dir, &["merge", "--abort"])
        .with_context(|| format!("执行 git merge --abort 失败: {}", repo_dir.display()))?;
    let raw = combine_output(&out);
    if !out.status.success() {
        bail!("中止合并失败: {raw}");
    }
    Ok(first_line_or(&raw, "已中止合并"))
}

/// 计算指定文件相对 HEAD 的行级 Diff
pub fn compute_file_diff(repo_dir: &Path, repo_name: &str, rel_path: &str) -> Result<FileDiff> {
    let old_text = git_show_spec(repo_dir, &format!("HEAD:{rel_path}")).unwrap_or_default();
    let abs_file = repo_dir.join(rel_path);
    let new_text = if abs_file.is_file() {
        fs::read_to_string(&abs_file).unwrap_or_else(|_| "<二进制或非 UTF-8 文件>".to_string())
    } else {
        String::new()
    };

    Ok(build_line_diff(repo_name, rel_path, &old_text, &new_text))
}

/// 计算历史 Commit 指定文件的行级 Diff（相对第一父提交）
pub fn compute_commit_file_diff(
    repo_dir: &Path,
    repo_name: &str,
    commit_hash: &str,
    rel_path: &str,
) -> Result<FileDiff> {
    let old_text =
        git_show_spec(repo_dir, &format!("{commit_hash}^:{rel_path}")).unwrap_or_default();
    let new_text =
        git_show_spec(repo_dir, &format!("{commit_hash}:{rel_path}")).unwrap_or_default();
    Ok(build_line_diff(repo_name, rel_path, &old_text, &new_text))
}

/// 计算已提交待推送（@{upstream}..HEAD）指定文件的行级 Diff
pub fn compute_unpushed_file_diff(
    repo_dir: &Path,
    repo_name: &str,
    rel_path: &str,
) -> Result<FileDiff> {
    let old_text =
        git_show_spec(repo_dir, &format!("@{{upstream}}:{rel_path}")).unwrap_or_default();
    let new_text = git_show_spec(repo_dir, &format!("HEAD:{rel_path}")).unwrap_or_default();
    Ok(build_line_diff(repo_name, rel_path, &old_text, &new_text))
}

fn build_line_diff(repo_name: &str, rel_path: &str, old_text: &str, new_text: &str) -> FileDiff {
    let diff = TextDiff::from_lines(old_text, new_text);
    let mut lines = Vec::new();
    let mut old_no = 1usize;
    let mut new_no = 1usize;

    for change in diff.iter_all_changes() {
        let raw_line = change.value().trim_end_matches(['\r', '\n']).to_string();
        match change.tag() {
            ChangeTag::Equal => {
                lines.push(DiffLine {
                    old_line: Some(old_no),
                    new_line: Some(new_no),
                    kind: DiffLineKind::Context,
                    text: raw_line,
                });
                old_no += 1;
                new_no += 1;
            }
            ChangeTag::Delete => {
                lines.push(DiffLine {
                    old_line: Some(old_no),
                    new_line: None,
                    kind: DiffLineKind::Delete,
                    text: raw_line,
                });
                old_no += 1;
            }
            ChangeTag::Insert => {
                lines.push(DiffLine {
                    old_line: None,
                    new_line: Some(new_no),
                    kind: DiffLineKind::Insert,
                    text: raw_line,
                });
                new_no += 1;
            }
        }
    }

    FileDiff {
        repo_name: repo_name.to_string(),
        rel_path: rel_path.to_string(),
        lines,
    }
}

/// 生成标准行级批注格式文本（供打回给目标终端）
pub fn format_review_comment(
    repo_name: &str,
    rel_path: &str,
    start_line: usize,
    end_line: usize,
    snippet: &str,
    comment: &str,
) -> String {
    let range_str = if start_line == end_line {
        format!("L{start_line}")
    } else {
        format!("L{start_line}-L{end_line}")
    };
    let clean_snippet = snippet.trim();
    if clean_snippet.is_empty() {
        format!(
            "[来自用户审阅批注 @{repo_name}/{rel_path}#{range_str}]\n{}",
            comment.trim()
        )
    } else {
        format!(
            "[来自用户审阅批注 @{repo_name}/{rel_path}#{range_str}]\n```text\n{clean_snippet}\n```\n{}",
            comment.trim()
        )
    }
}

fn git_show_spec(repo_dir: &Path, spec: &str) -> Option<String> {
    let out = run_git_raw(repo_dir, &["show", spec]).ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

pub(crate) fn current_branch(repo_dir: &Path) -> String {
    match run_git_raw(repo_dir, &["rev-parse", "--abbrev-ref", "HEAD"]) {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => "HEAD".to_string(),
    }
}

/// 放弃指定文件的未提交修改（Untracked 删除，Added 撤出暂存，其余恢复至 HEAD）
pub fn discard_file_changes(repo_dir: &Path, rel_path: &str, kind: FileChangeKind) -> Result<()> {
    if kind == FileChangeKind::Untracked {
        let target = repo_dir.join(rel_path);
        if let Ok(meta) = fs::symlink_metadata(&target) {
            if meta.is_dir() {
                fs::remove_dir_all(&target)
                    .with_context(|| format!("删除未跟踪目录失败: {}", target.display()))?;
            } else {
                fs::remove_file(&target)
                    .with_context(|| format!("删除未跟踪文件失败: {}", target.display()))?;
            }
        } else {
            let out = run_git_raw(repo_dir, &["clean", "-fd", "--", rel_path])
                .with_context(|| format!("执行 git clean 失败: {}", repo_dir.display()))?;
            if !out.status.success() {
                bail!("清理未跟踪文件 {rel_path} 失败: {}", combine_output(&out));
            }
        }
        // 清理因删除未跟踪文件而变空的父目录（停在 repo_dir）
        let mut cur_parent = target.parent();
        while let Some(dir) = cur_parent {
            if dir == repo_dir || !dir.starts_with(repo_dir) {
                break;
            }
            if fs::remove_dir(dir).is_err() {
                break;
            }
            cur_parent = dir.parent();
        }
        if fs::symlink_metadata(&target).is_ok() {
            bail!("未跟踪文件仍存在，无法删除: {}", target.display());
        }
        return Ok(());
    }

    if kind == FileChangeKind::Added {
        let output = run_git_raw(repo_dir, &["rm", "-f", "--", rel_path])
            .with_context(|| format!("执行 git rm -f 失败: {}", repo_dir.display()))?;
        if !output.status.success() {
            bail!("还原新增文件 {rel_path} 失败: {}", combine_output(&output));
        }
        return Ok(());
    }

    let output = if ref_exists(repo_dir, "HEAD") {
        run_git_raw(repo_dir, &["checkout", "HEAD", "--", rel_path])
    } else {
        run_git_raw(repo_dir, &["checkout", "--", rel_path])
    }
    .with_context(|| format!("执行 git checkout 失败: {}", repo_dir.display()))?;
    if !output.status.success() {
        bail!("还原文件 {rel_path} 失败: {}", combine_output(&output));
    }
    Ok(())
}

/// 暂存并提交全部变更（兼容既有调用）
pub fn commit_repo_changes(repo_dir: &Path, message: &str) -> Result<String> {
    commit_selected_changes(repo_dir, message, None)
}

static PARTIAL_INDEX_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

struct TempIndexGuard {
    path: PathBuf,
}

impl TempIndexGuard {
    fn new(git_dir: &Path) -> Self {
        let seq = PARTIAL_INDEX_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let pid = std::process::id();
        let path = git_dir.join(format!("arbiter-partial-index-{pid}-{seq}"));
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        Self { path }
    }
}

impl Drop for TempIndexGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        let lock_path = PathBuf::from(format!("{}.lock", self.path.display()));
        let _ = fs::remove_file(lock_path);
    }
}

fn resolve_git_dir(repo_dir: &Path) -> Result<PathBuf> {
    let out = run_git_raw(repo_dir, &["rev-parse", "--git-dir"])
        .with_context(|| format!("解析 Git 目录失败: {}", repo_dir.display()))?;
    if !out.status.success() {
        bail!("当前目录不是有效的 Git 仓库: {}", combine_output(&out));
    }
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if raw.is_empty() {
        bail!("无法解析 Git 目录路径");
    }
    let p = PathBuf::from(&raw);
    Ok(if p.is_absolute() {
        p
    } else {
        repo_dir.join(p)
    })
}

fn resolve_git_common_dir_readonly(repo_dir: &Path) -> Result<PathBuf> {
    let out = run_git_readonly_isolated(repo_dir, &["rev-parse", "--git-common-dir"], &[])
        .with_context(|| format!("解析 Git 公共目录失败: {}", repo_dir.display()))?;
    if !out.status.success() {
        bail!("当前目录不是有效的 Git 仓库: {}", combine_output(&out));
    }
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if raw.is_empty() {
        bail!("无法解析 Git 公共目录路径");
    }
    let p = PathBuf::from(&raw);
    Ok(if p.is_absolute() {
        p
    } else {
        repo_dir.join(p)
    })
}

fn resolve_base_tree_with_isolation(
    repo_dir: &Path,
    force_readonly: bool,
) -> Result<(bool, String)> {
    let has_head = run_git_with_isolation(
        repo_dir,
        &["rev-parse", "--verify", "--quiet", "HEAD"],
        &[],
        force_readonly,
    )
    .is_ok_and(|o| o.status.success());
    if has_head {
        return Ok((true, "HEAD".to_string()));
    }
    let empty_tree_out = run_git_with_isolation(
        repo_dir,
        &["hash-object", "-t", "tree", "--stdin"],
        &[],
        force_readonly,
    )
    .with_context(|| format!("计算空树 OID 失败: {}", repo_dir.display()))?;
    if !empty_tree_out.status.success() {
        bail!("计算空树 OID 失败: {}", combine_output(&empty_tree_out));
    }
    let empty_oid = String::from_utf8_lossy(&empty_tree_out.stdout)
        .trim()
        .to_string();
    if empty_oid.is_empty() {
        bail!("计算空树 OID 返回为空");
    }
    Ok((false, empty_oid))
}

/// 纯索引/树展开部分提交路径（取消 `git status`，绝不触发选集外工作区过滤器）
fn expand_partial_commit_paths_readonly(
    repo_dir: &Path,
    paths: &[String],
    base_tree: &str,
) -> Result<Vec<String>> {
    let mut renames: Vec<(String, String)> = Vec::new();
    let out = run_git_readonly_isolated(
        repo_dir,
        &[
            "--literal-pathspecs",
            "diff",
            "--cached",
            "--raw",
            "-M",
            "-z",
            "--no-ext-diff",
            "--no-textconv",
            base_tree,
        ],
        &[],
    )
    .with_context(|| format!("读取索引重命名映射失败: {}", repo_dir.display()))?;
    if out.status.success() {
        let mut parts = out.stdout.split(|&b| b == 0);
        while let Some(header_bytes) = parts.next() {
            if header_bytes.is_empty() {
                continue;
            }
            let header = String::from_utf8_lossy(header_bytes);
            if !header.starts_with(':') {
                continue;
            }
            let status = header.split_whitespace().last().unwrap_or("");
            let Some(p1_bytes) = parts.next() else {
                break;
            };
            let p1 = String::from_utf8_lossy(p1_bytes).to_string();
            if status.starts_with('R') || status.starts_with('C') {
                let Some(p2_bytes) = parts.next() else {
                    break;
                };
                let p2 = String::from_utf8_lossy(p2_bytes).to_string();
                renames.push((p1, p2));
            }
        }
    }

    let mut seen = HashSet::new();
    let mut expanded = Vec::new();
    let mut push_unique = |p: String| {
        if !p.is_empty() && seen.insert(p.clone()) {
            expanded.push(p);
        }
    };

    for raw in paths {
        if raw.trim().is_empty() {
            continue;
        }
        if let Some((orig, new_p)) = renames
            .iter()
            .find(|(orig, new_p)| new_p == raw || orig == raw)
        {
            push_unique(orig.clone());
            push_unique(new_p.clone());
        } else {
            push_unique(raw.clone());
        }
    }
    Ok(expanded)
}

struct PopulatedTempIndex {
    effective_add_paths: Vec<String>,
    #[allow(dead_code)]
    noop_vanished_paths: Vec<String>,
}

/// 共享临时索引装配：过滤无 HEAD 仓已暂存后磁盘删除路径（AD），有效选集为空时早退跳过 `add -A --`
fn populate_selected_temp_index(
    repo_dir: &Path,
    expanded_paths: &[String],
    idx_path: &Path,
    env_overrides: &[(&str, &OsStr)],
    force_readonly: bool,
) -> Result<PopulatedTempIndex> {
    let (has_head, _base_tree) = resolve_base_tree_with_isolation(repo_dir, force_readonly)?;
    let mut full_env: Vec<(&str, &OsStr)> = Vec::with_capacity(env_overrides.len() + 1);
    full_env.push(("GIT_INDEX_FILE", idx_path.as_os_str()));
    full_env.extend_from_slice(env_overrides);

    let mut base_tree_paths: HashSet<String> = HashSet::new();
    if has_head {
        let rt_out = run_git_with_isolation(
            repo_dir,
            &["read-tree", "HEAD"],
            &full_env,
            force_readonly,
        )
        .with_context(|| format!("构建临时索引失败: {}", repo_dir.display()))?;
        if !rt_out.status.success() {
            bail!("构建临时索引失败: {}", combine_output(&rt_out));
        }

        let ls_out = run_git_with_isolation(
            repo_dir,
            &["ls-files", "-z"],
            &full_env,
            force_readonly,
        )
        .with_context(|| format!("读取临时基线索引路径失败: {}", repo_dir.display()))?;
        if !ls_out.status.success() {
            bail!("读取临时基线索引路径失败: {}", combine_output(&ls_out));
        }
        for entry in ls_out.stdout.split(|&b| b == 0) {
            if !entry.is_empty() {
                base_tree_paths.insert(String::from_utf8_lossy(entry).to_string());
            }
        }
    }

    let mut effective_add_paths = Vec::new();
    let mut noop_vanished_paths = Vec::new();
    for p in expanded_paths {
        let in_base_tree = base_tree_paths.contains(p);
        let on_disk = fs::symlink_metadata(repo_dir.join(p)).is_ok();
        if in_base_tree || on_disk {
            effective_add_paths.push(p.clone());
        } else {
            noop_vanished_paths.push(p.clone());
        }
    }

    if effective_add_paths.is_empty() {
        return Ok(PopulatedTempIndex {
            effective_add_paths,
            noop_vanished_paths,
        });
    }

    let mut add_args: Vec<&str> = Vec::with_capacity(effective_add_paths.len() + 4);
    add_args.push("--literal-pathspecs");
    add_args.push("add");
    add_args.push("-A");
    add_args.push("--");
    for p in &effective_add_paths {
        add_args.push(p.as_str());
    }
    let add_out = run_git_with_isolation(repo_dir, &add_args, &full_env, force_readonly)
        .with_context(|| format!("执行部分 git add 失败: {}", repo_dir.display()))?;
    if !add_out.status.success() {
        bail!("git add 指定文件失败: {}", combine_output(&add_out));
    }

    Ok(PopulatedTempIndex {
        effective_add_paths,
        noop_vanished_paths,
    })
}

fn commit_selected_paths_isolated(
    repo_dir: &Path,
    msg: &str,
    paths: &[String],
) -> Result<String> {
    if paths.is_empty() {
        bail!("请至少勾选 1 个要提交的文件");
    }

    let git_dir = resolve_git_dir(repo_dir)?;
    for state_file in ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"] {
        if git_dir.join(state_file).exists() {
            bail!("当前仓库存在未完成的 {state_file} 操作，不支持部分路径提交，请先完成或中止当前操作");
        }
    }

    let (_, base_tree) = resolve_base_tree_with_isolation(repo_dir, true)?;
    let expanded_paths = expand_partial_commit_paths_readonly(repo_dir, paths, &base_tree)?;
    if expanded_paths.is_empty() {
        bail!("请至少勾选 1 个要提交的文件");
    }

    let temp_index = TempIndexGuard::new(&git_dir);
    let idx_path = temp_index.path.as_path();
    let populated =
        populate_selected_temp_index(repo_dir, &expanded_paths, idx_path, &[], false)?;
    if populated.effective_add_paths.is_empty() {
        bail!("所选文件没有可提交的变更");
    }

    let diff_out =
        run_git_raw_with_index(repo_dir, Some(idx_path), &["diff", "--cached", "--quiet"])
            .with_context(|| format!("检查临时索引变更失败: {}", repo_dir.display()))?;
    match diff_out.status.code() {
        Some(1) => {}
        Some(0) => bail!("所选文件没有可提交的变更"),
        _ => bail!("检查临时索引变更失败: {}", combine_output(&diff_out)),
    }

    let commit_out = run_git_raw_with_index(repo_dir, Some(idx_path), &["commit", "-m", msg])
        .with_context(|| format!("执行 git commit 失败: {}", repo_dir.display()))?;
    let raw = combine_output(&commit_out);
    if !commit_out.status.success() {
        bail!("git commit 失败: {raw}");
    }

    // 提交成功后同步真实索引中已提交路径的 HEAD 状态，保留未勾选的既有暂存文件
    let mut reset_args: Vec<&str> = Vec::with_capacity(expanded_paths.len() + 4);
    reset_args.push("--literal-pathspecs");
    reset_args.push("reset");
    reset_args.push("HEAD");
    reset_args.push("--");
    for p in &expanded_paths {
        reset_args.push(p.as_str());
    }
    let reset_out = run_git_raw(repo_dir, &reset_args)
        .with_context(|| format!("同步真实索引失败: {}", repo_dir.display()))?;
    if !reset_out.status.success() {
        for p in &expanded_paths {
            let _ = run_git_raw(
                repo_dir,
                &["--literal-pathspecs", "reset", "HEAD", "--", p.as_str()],
            );
        }
    }

    Ok(first_line_or(&raw, "提交成功"))
}

/// 阶段交付与 Diff 页按需 AI 生成提交说明用的只读部分提交 Diff 快照
#[derive(Debug, Clone)]
pub struct SelectedDiffForAi {
    pub files: Vec<String>,
    pub stat_summary: String,
    pub diff_excerpt: String,
    pub fingerprint: String,
    pub truncated: bool,
}

struct AiDiffTempDirGuard {
    root: PathBuf,
    index_path: PathBuf,
    objects_dir: PathBuf,
}

impl AiDiffTempDirGuard {
    fn new() -> Result<Self> {
        let root = std::env::temp_dir().join(format!("arbiter-ai-diff-{}", uuid::Uuid::new_v4()));
        let index_path = root.join("index");
        let objects_dir = root.join("objects");
        fs::create_dir_all(&objects_dir)
            .with_context(|| format!("创建 AI Diff 隔离临时目录失败: {}", objects_dir.display()))?;
        Ok(Self {
            root,
            index_path,
            objects_dir,
        })
    }
}

impl Drop for AiDiffTempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn build_ai_alternate_object_dirs(git_common_dir: &Path) -> Result<OsString> {
    let common_objects = git_common_dir.join("objects");
    let mut dirs: Vec<PathBuf> = vec![common_objects.clone()];
    let alternates_file = common_objects.join("info").join("alternates");
    if let Ok(text) = fs::read_to_string(&alternates_file) {
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let p = PathBuf::from(trimmed);
            let resolved = if p.is_absolute() {
                p
            } else {
                common_objects.join(p)
            };
            if !dirs.contains(&resolved) {
                dirs.push(resolved);
            }
        }
    }
    if let Some(existing) = std::env::var_os("GIT_ALTERNATE_OBJECT_DIRECTORIES") {
        for p in std::env::split_paths(&existing) {
            if !p.as_os_str().is_empty() && !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    std::env::join_paths(dirs).context("拼接 GIT_ALTERNATE_OBJECT_DIRECTORIES 失败")
}

fn check_active_filters_readonly(repo_dir: &Path, expanded_paths: &[String]) -> Result<()> {
    if expanded_paths.is_empty() {
        return Ok(());
    }
    let mut args: Vec<&str> = Vec::with_capacity(expanded_paths.len() + 5);
    args.push("--literal-pathspecs");
    args.push("check-attr");
    args.push("-z");
    args.push("filter");
    args.push("--");
    for p in expanded_paths {
        args.push(p.as_str());
    }
    let out = run_git_readonly_isolated(repo_dir, &args, &[])
        .with_context(|| format!("检查 Git filter 属性失败: {}", repo_dir.display()))?;
    if !out.status.success() {
        bail!("检查 Git filter 属性失败: {}", combine_output(&out));
    }

    let mut filter_names = BTreeSet::new();
    let mut parts = out.stdout.split(|&b| b == 0);
    while let (Some(_path), Some(attr), Some(val)) = (parts.next(), parts.next(), parts.next()) {
        if String::from_utf8_lossy(attr) != "filter" {
            continue;
        }
        let name = String::from_utf8_lossy(val);
        let trimmed = name.trim();
        if !trimmed.is_empty() && !matches!(trimmed, "unspecified" | "unset" | "set") {
            filter_names.insert(trimmed.to_string());
        }
    }

    for name in filter_names {
        for suffix in ["clean", "process"] {
            let key = format!("filter.{name}.{suffix}");
            if let Ok(cfg_out) =
                run_git_readonly_isolated(repo_dir, &["config", "--get", &key], &[])
                && cfg_out.status.success()
                && !String::from_utf8_lossy(&cfg_out.stdout).trim().is_empty()
            {
                bail!("UnsafeGitFilter: 选中路径命中外部过滤器 {key}");
            }
        }
    }
    Ok(())
}

struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c,
                0x1f83d9ab, 0x5be0cd19,
            ],
            buffer: [0; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
            0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
            0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
            0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
            0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
            0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
            0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
            0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
            0xc67178f2,
        ];
        let mut w = [0u32; 64];
        for (i, chunk) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    fn update(&mut self, data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        let mut offset = 0;
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buffer[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            offset += take;
            if self.buf_len == 64 {
                Self::compress(&mut self.state, &self.buffer);
                self.buf_len = 0;
            }
        }
        while offset + 64 <= data.len() {
            let block: &[u8; 64] = data[offset..offset + 64].try_into().expect("64 bytes");
            Self::compress(&mut self.state, block);
            offset += 64;
        }
        if offset < data.len() {
            let rem = data.len() - offset;
            self.buffer[..rem].copy_from_slice(&data[offset..]);
            self.buf_len = rem;
        }
    }

    fn finish_hex(mut self) -> String {
        let total_bits = self.total_len.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buf_len != 56 {
            let pad_len = if self.buf_len < 56 {
                56 - self.buf_len
            } else {
                64 - self.buf_len
            };
            self.update(&vec![0u8; pad_len]);
        }
        self.update(&total_bits.to_be_bytes());
        let mut hex = String::with_capacity(64);
        for word in self.state {
            use std::fmt::Write;
            let _ = write!(&mut hex, "{word:08x}");
        }
        hex
    }
}

fn compute_ai_diff_fingerprint(
    has_head: bool,
    expanded_paths: &[String],
    raw_diff_z_bytes: &[u8],
) -> String {
    let mut sorted_paths = expanded_paths.to_vec();
    sorted_paths.sort();

    let mut hasher = Sha256::new();
    hasher.update(&[u8::from(has_head)]);
    hasher.update(&(sorted_paths.len() as u64).to_le_bytes());
    for p in &sorted_paths {
        hasher.update(&(p.len() as u64).to_le_bytes());
        hasher.update(p.as_bytes());
    }
    hasher.update(&(raw_diff_z_bytes.len() as u64).to_le_bytes());
    hasher.update(raw_diff_z_bytes);
    hasher.finish_hex()
}

struct RawCachedDiffEntry {
    rel_path: String,
    old_mode: String,
    new_mode: String,
    new_oid: String,
    status: String,
}

fn parse_raw_diff_z_entries(stdout: &[u8]) -> Vec<RawCachedDiffEntry> {
    let mut entries = Vec::new();
    let mut parts = stdout.split(|&b| b == 0);
    while let Some(header_bytes) = parts.next() {
        if header_bytes.is_empty() {
            continue;
        }
        let header = String::from_utf8_lossy(header_bytes);
        if !header.starts_with(':') {
            continue;
        }
        let cols: Vec<&str> = header[1..].split_whitespace().collect();
        if cols.len() < 5 {
            continue;
        }
        let old_mode = cols[0].to_string();
        let new_mode = cols[1].to_string();
        let new_oid = cols[3].to_string();
        let status = cols[4].to_string();
        let Some(p1_bytes) = parts.next() else {
            break;
        };
        let p1 = String::from_utf8_lossy(p1_bytes).to_string();
        let rel_path = if status.starts_with('R') || status.starts_with('C') {
            let Some(p2_bytes) = parts.next() else {
                break;
            };
            String::from_utf8_lossy(p2_bytes).to_string()
        } else {
            p1
        };
        if !rel_path.is_empty() {
            entries.push(RawCachedDiffEntry {
                rel_path,
                old_mode,
                new_mode,
                new_oid,
                status,
            });
        }
    }
    entries
}

fn parse_numstat_z_binary_paths(stdout: &[u8]) -> HashSet<String> {
    let mut binary_paths = HashSet::new();
    let mut parts = stdout.split(|&b| b == 0);
    while let Some(rec_bytes) = parts.next() {
        if rec_bytes.is_empty() {
            continue;
        }
        let rec = String::from_utf8_lossy(rec_bytes);
        let mut cols = rec.splitn(3, '\t');
        let added = cols.next().unwrap_or("");
        let deleted = cols.next().unwrap_or("");
        let path_part = cols.next().unwrap_or("");
        let rel_path = if path_part.is_empty() {
            let _old = parts.next();
            parts
                .next()
                .map(|b| String::from_utf8_lossy(b).to_string())
                .unwrap_or_default()
        } else {
            path_part.to_string()
        };
        if (added == "-" || deleted == "-") && !rel_path.is_empty() {
            binary_paths.insert(rel_path);
        }
    }
    binary_paths
}

fn is_ai_diff_lockfile(rel_path: &str) -> bool {
    let file_name = Path::new(rel_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(rel_path);
    matches!(
        file_name,
        "Cargo.lock" | "package-lock.json" | "pnpm-lock.yaml" | "yarn.lock" | "go.sum"
    )
}

fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_string(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}

/// 在全只读隔离环境采集选定文件等价部分提交的 Diff 快照与完整指纹（`.git/` 零写入）
pub fn collect_selected_files_diff_for_ai(
    repo_dir: &Path,
    selected_files: &[String],
    max_bytes: usize,
) -> anyhow::Result<SelectedDiffForAi> {
    if selected_files.is_empty() {
        return Ok(SelectedDiffForAi {
            files: Vec::new(),
            stat_summary: String::new(),
            diff_excerpt: String::new(),
            fingerprint: compute_ai_diff_fingerprint(false, &[], &[]),
            truncated: false,
        });
    }

    let (has_head, base_tree) = resolve_base_tree_with_isolation(repo_dir, true)?;
    let expanded_paths =
        expand_partial_commit_paths_readonly(repo_dir, selected_files, &base_tree)?;
    if expanded_paths.is_empty() {
        return Ok(SelectedDiffForAi {
            files: Vec::new(),
            stat_summary: String::new(),
            diff_excerpt: String::new(),
            fingerprint: compute_ai_diff_fingerprint(has_head, &[], &[]),
            truncated: false,
        });
    }

    // 触碰工作区内容前先检查选中路径是否命中活跃 clean/process 外部过滤器
    check_active_filters_readonly(repo_dir, &expanded_paths)?;

    let git_common_dir = resolve_git_common_dir_readonly(repo_dir)?;
    let guard = AiDiffTempDirGuard::new()?;
    let alt_objects = build_ai_alternate_object_dirs(&git_common_dir)?;
    let obj_envs: [(&str, &OsStr); 2] = [
        ("GIT_OBJECT_DIRECTORY", guard.objects_dir.as_os_str()),
        ("GIT_ALTERNATE_OBJECT_DIRECTORIES", alt_objects.as_os_str()),
    ];

    let populated = populate_selected_temp_index(
        repo_dir,
        &expanded_paths,
        &guard.index_path,
        &obj_envs,
        true,
    )?;
    if populated.effective_add_paths.is_empty() {
        return Ok(SelectedDiffForAi {
            files: Vec::new(),
            stat_summary: String::new(),
            diff_excerpt: String::new(),
            fingerprint: compute_ai_diff_fingerprint(has_head, &expanded_paths, &[]),
            truncated: false,
        });
    }

    let full_env: [(&str, &OsStr); 3] = [
        ("GIT_INDEX_FILE", guard.index_path.as_os_str()),
        ("GIT_OBJECT_DIRECTORY", guard.objects_dir.as_os_str()),
        ("GIT_ALTERNATE_OBJECT_DIRECTORIES", alt_objects.as_os_str()),
    ];

    let raw_out = run_git_readonly_isolated(
        repo_dir,
        &[
            "--literal-pathspecs",
            "diff",
            "--cached",
            "--raw",
            "--no-abbrev",
            "-z",
            "-M",
            "--no-ext-diff",
            "--no-textconv",
            &base_tree,
        ],
        &full_env,
    )
    .with_context(|| format!("采集部分提交 raw diff 失败: {}", repo_dir.display()))?;
    if !raw_out.status.success() {
        bail!("采集部分提交 raw diff 失败: {}", combine_output(&raw_out));
    }

    let fingerprint = compute_ai_diff_fingerprint(has_head, &expanded_paths, &raw_out.stdout);
    let raw_entries = parse_raw_diff_z_entries(&raw_out.stdout);
    if raw_entries.is_empty() {
        return Ok(SelectedDiffForAi {
            files: Vec::new(),
            stat_summary: String::new(),
            diff_excerpt: String::new(),
            fingerprint,
            truncated: false,
        });
    }

    let files: Vec<String> = raw_entries.iter().map(|e| e.rel_path.clone()).collect();

    let stat_out = run_git_readonly_isolated(
        repo_dir,
        &[
            "--literal-pathspecs",
            "diff",
            "--cached",
            "-M",
            "--no-ext-diff",
            "--no-textconv",
            "--stat",
            &base_tree,
        ],
        &full_env,
    )
    .with_context(|| format!("采集部分提交 stat 失败: {}", repo_dir.display()))?;
    let stat_summary = if stat_out.status.success() {
        String::from_utf8_lossy(&stat_out.stdout).trim().to_string()
    } else {
        String::new()
    };

    let numstat_out = run_git_readonly_isolated(
        repo_dir,
        &[
            "--literal-pathspecs",
            "diff",
            "--cached",
            "--numstat",
            "-z",
            "-M",
            "--no-ext-diff",
            "--no-textconv",
            &base_tree,
        ],
        &full_env,
    )
    .with_context(|| format!("采集部分提交 numstat 失败: {}", repo_dir.display()))?;
    let binary_paths = if numstat_out.status.success() {
        parse_numstat_z_binary_paths(&numstat_out.stdout)
    } else {
        HashSet::new()
    };

    let mut symlink_notes = Vec::new();
    let mut filtered_text_paths = Vec::new();
    for entry in &raw_entries {
        if entry.new_mode == "120000" {
            let target = run_git_readonly_isolated(
                repo_dir,
                &["cat-file", "blob", &entry.new_oid],
                &full_env,
            )
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .or_else(|| {
                fs::read_link(repo_dir.join(&entry.rel_path))
                    .ok()
                    .map(|p| p.to_string_lossy().to_string())
            })
            .unwrap_or_default();
            symlink_notes.push(format!(
                "symlink (mode 120000): {} -> {}",
                entry.rel_path, target
            ));
            continue;
        }
        if entry.old_mode == "120000" && entry.new_mode == "000000" {
            symlink_notes.push(format!("symlink deleted (mode 120000): {}", entry.rel_path));
            continue;
        }
        if is_ai_diff_lockfile(&entry.rel_path) || binary_paths.contains(&entry.rel_path) {
            continue;
        }
        if !entry.status.starts_with('D') && !entry.new_oid.bytes().all(|b| b == b'0') {
            let is_nul_bin = run_git_readonly_isolated(
                repo_dir,
                &["cat-file", "blob", &entry.new_oid],
                &full_env,
            )
            .ok()
            .filter(|o| o.status.success())
            .is_some_and(|o| o.stdout.iter().take(8192).any(|&b| b == 0));
            if is_nul_bin {
                continue;
            }
        }
        filtered_text_paths.push(entry.rel_path.clone());
    }

    let mut raw_excerpt = symlink_notes.join("\n");
    if !filtered_text_paths.is_empty() {
        let mut diff_args: Vec<&str> = Vec::with_capacity(filtered_text_paths.len() + 10);
        diff_args.push("--literal-pathspecs");
        diff_args.push("diff");
        diff_args.push("--cached");
        diff_args.push("-M");
        diff_args.push("--no-ext-diff");
        diff_args.push("--no-textconv");
        diff_args.push("--unified=2");
        diff_args.push(&base_tree);
        diff_args.push("--");
        for p in &filtered_text_paths {
            diff_args.push(p.as_str());
        }
        let diff_out = run_git_readonly_isolated(repo_dir, &diff_args, &full_env)
            .with_context(|| format!("采集部分提交 unified diff 失败: {}", repo_dir.display()))?;
        if !diff_out.status.success() {
            bail!(
                "采集部分提交 unified diff 失败: {}",
                combine_output(&diff_out)
            );
        }
        let text_diff = String::from_utf8_lossy(&diff_out.stdout);
        let trimmed_diff = text_diff.trim();
        if !trimmed_diff.is_empty() {
            if !raw_excerpt.is_empty() {
                raw_excerpt.push_str("\n\n");
            }
            raw_excerpt.push_str(trimmed_diff);
        }
    }

    let (diff_excerpt, truncated) = truncate_utf8_bytes(&raw_excerpt, max_bytes);
    Ok(SelectedDiffForAi {
        files,
        stat_summary,
        diff_excerpt,
        fingerprint,
        truncated,
    })
}

/// 支持部分勾选文件暂存并提交（selected_paths 为 None 时提交全部变更）
pub fn commit_selected_changes(
    repo_dir: &Path,
    message: &str,
    selected_paths: Option<&[String]>,
) -> Result<String> {
    let msg = message.trim();
    if msg.is_empty() {
        bail!("Commit 信息不能为空");
    }

    match selected_paths {
        None => {
            let add_out = run_git_raw(repo_dir, &["add", "-A"])
                .with_context(|| format!("执行 git add -A 失败: {}", repo_dir.display()))?;
            if !add_out.status.success() {
                bail!("git add 失败: {}", combine_output(&add_out));
            }
            let commit_out = run_git_raw(repo_dir, &["commit", "-m", msg])
                .with_context(|| format!("执行 git commit 失败: {}", repo_dir.display()))?;
            let raw = combine_output(&commit_out);
            if !commit_out.status.success() {
                bail!("git commit 失败: {raw}");
            }
            Ok(first_line_or(&raw, "提交成功"))
        }
        Some(paths) => commit_selected_paths_isolated(repo_dir, msg, paths),
    }
}

/// 检查仓库是否存在可弹出的 Stash 记录
pub fn has_stash_entries(repo_dir: &Path) -> bool {
    run_git_raw(
        repo_dir,
        &["rev-parse", "--verify", "--quiet", "refs/stash"],
    )
    .is_ok_and(|o| o.status.success())
}

/// 检查仓库是否存在未提交修改（含未跟踪文件）
pub fn has_uncommitted_changes(repo_dir: &Path) -> bool {
    run_git_raw(repo_dir, &["status", "--porcelain", "-uall"])
        .is_ok_and(|o| o.status.success() && !o.stdout.iter().all(|b| b.is_ascii_whitespace()))
}

/// 暂存当前未提交改动（含未跟踪文件）
pub fn stash_push(repo_dir: &Path, message: Option<&str>) -> Result<String> {
    let args: Vec<&str> = match message.map(str::trim).filter(|s| !s.is_empty()) {
        Some(m) => vec!["stash", "push", "-u", "-m", m],
        None => vec!["stash", "push", "-u"],
    };
    let out = run_git_raw(repo_dir, &args)
        .with_context(|| format!("执行 git stash push 失败: {}", repo_dir.display()))?;
    let raw = combine_output(&out);
    if !out.status.success() {
        bail!("Stash 失败: {raw}");
    }
    Ok(first_line_or(&raw, "已暂存工作区变更"))
}

/// 弹出最近一次 Stash
pub fn stash_pop(repo_dir: &Path) -> Result<String> {
    let out = run_git_raw(repo_dir, &["stash", "pop"])
        .with_context(|| format!("执行 git stash pop 失败: {}", repo_dir.display()))?;
    let raw = combine_output(&out);
    if !out.status.success() {
        if raw.contains("needs merge") || raw.contains("CONFLICT") {
            bail!("存在合并冲突: {raw}");
        }
        bail!("Stash Pop 失败: {raw}");
    }
    Ok(first_line_or(&raw, "已恢复最近暂存"))
}

/// 检查仓库工作树是否存在未提交修改（含未跟踪文件）
pub fn is_working_tree_dirty(repo_dir: &Path) -> Result<bool> {
    let out = run_git_raw(repo_dir, &["status", "--porcelain", "-uall"])
        .with_context(|| format!("检查工作树状态失败: {}", repo_dir.display()))?;
    if !out.status.success() {
        bail!("检查工作树状态失败: {}", combine_output(&out));
    }
    Ok(!out.stdout.iter().all(|b| b.is_ascii_whitespace()))
}

/// 暂存工作树全部未提交变更（含未跟踪文件）
pub fn stash_working_tree(repo_dir: &Path, message: &str) -> Result<String> {
    stash_push(
        repo_dir,
        if message.trim().is_empty() {
            None
        } else {
            Some(message)
        },
    )
}

/// 列出仓库配置的所有 remote 名称
pub fn list_repo_remotes(repo_dir: &Path) -> Result<Vec<String>> {
    let out = run_git_raw(repo_dir, &["remote"])
        .with_context(|| format!("读取 Git remote 列表失败: {}", repo_dir.display()))?;
    if !out.status.success() {
        bail!("读取 Git remote 列表失败: {}", combine_output(&out));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect())
}

/// 单个 remote 下的分支分组
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBranchGroup {
    pub remote: String,
    pub branches: Vec<String>,
}

/// 仓库完整分支目录（当前分支、本地分支与全部 remote 分支）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoBranchCatalog {
    pub current_branch: String,
    pub local_branches: Vec<String>,
    pub remotes: Vec<String>,
    pub remote_branches: Vec<RemoteBranchGroup>,
}

/// 枚举仓库当前分支、本地分支及所有 remote 下的远端分支
pub fn list_repo_branches_all(repo_dir: &Path) -> Result<RepoBranchCatalog> {
    let remotes = list_repo_remotes(repo_dir)?;
    let read_refs = |prefix: &str, remote_name: Option<&str>| -> Result<Vec<String>> {
        let out = run_git_raw(
            repo_dir,
            &["for-each-ref", "--format=%(refname:short)", prefix],
        )
        .with_context(|| format!("读取分支引用失败({prefix}): {}", repo_dir.display()))?;
        if !out.status.success() {
            bail!("读取分支引用失败({prefix}): {}", combine_output(&out));
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|s| {
                !s.is_empty()
                    && !s.ends_with("/HEAD")
                    && remote_name.is_none_or(|r| *s != r)
            })
            .map(ToString::to_string)
            .collect())
    };

    let current = current_branch(repo_dir);
    let local_branches = read_refs("refs/heads", None)?;
    let mut remote_branches = Vec::with_capacity(remotes.len());
    for remote in &remotes {
        let prefix = format!("refs/remotes/{remote}");
        let branches = read_refs(&prefix, Some(remote.as_str()))?;
        remote_branches.push(RemoteBranchGroup {
            remote: remote.clone(),
            branches,
        });
    }

    Ok(RepoBranchCatalog {
        current_branch: current,
        local_branches,
        remotes,
        remote_branches,
    })
}

/// 列出仓库本地分支与 origin 远端分支
pub fn list_repo_branches(repo_dir: &Path) -> (Vec<String>, Vec<String>) {
    let read_refs = |prefix: &str| -> Vec<String> {
        let Ok(out) = run_git_raw(
            repo_dir,
            &["for-each-ref", "--format=%(refname:short)", prefix],
        ) else {
            return Vec::new();
        };
        if !out.status.success() {
            return Vec::new();
        }
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "origin/HEAD" && !s.ends_with("/HEAD"))
            .map(ToString::to_string)
            .collect()
    };
    (read_refs("refs/heads"), read_refs("refs/remotes/origin"))
}

fn is_same_name_remote_tracking_base(repo_dir: &Path, base: &str, branch_name: &str) -> bool {
    let trimmed = base.trim();
    if let Some(rest) = trimmed.strip_prefix("refs/remotes/") {
        if let Some((_remote, short)) = rest.split_once('/')
            && short == branch_name
        {
            return true;
        }
    }
    let remotes = list_repo_remotes(repo_dir).unwrap_or_default();
    remotes.iter().any(|remote| {
        trimmed == format!("{remote}/{branch_name}")
            || trimmed == format!("refs/remotes/{remote}/{branch_name}")
    })
}

/// 切换分支或从指定基线新建并切换分支
pub fn checkout_or_create_branch(
    repo_dir: &Path,
    branch: &str,
    create_from: Option<&str>,
) -> Result<String> {
    let name = branch.trim();
    if name.is_empty() {
        bail!("分支名称不能为空");
    }
    let out = if let Some(base) = create_from.map(str::trim).filter(|s| !s.is_empty()) {
        if is_same_name_remote_tracking_base(repo_dir, base, name) {
            run_git_raw(repo_dir, &["checkout", "-b", name, base])
        } else {
            run_git_raw(repo_dir, &["checkout", "--no-track", "-b", name, base])
        }
    } else if name.starts_with("origin/") {
        let local_name = name.trim_start_matches("origin/");
        if ref_exists(repo_dir, &format!("refs/heads/{local_name}")) {
            run_git_raw(repo_dir, &["checkout", local_name])
        } else {
            run_git_raw(repo_dir, &["checkout", "-b", local_name, "--track", name])
        }
    } else {
        run_git_raw(repo_dir, &["checkout", name])
    }
    .with_context(|| format!("切换分支失败: {}", repo_dir.display()))?;

    let raw = combine_output(&out);
    if !out.status.success() {
        bail!("切换分支失败: {raw}");
    }
    Ok(first_line_or(&raw, &format!("已切换到 {name}")))
}

/// 判断 Git 删除分支失败信息是否为「分支尚未完全合并」
pub fn is_unmerged_branch_error(err_msg: &str) -> bool {
    let lower = err_msg.to_lowercase();
    lower.contains("not fully merged") || err_msg.contains("未完全合并")
}

/// 删除本地分支（当前检出分支不可删除；`force=false` 执行 `-d`，`force=true` 执行 `-D`）
pub fn delete_local_branch(repo_dir: &Path, branch: &str, force: bool) -> Result<String> {
    let name = branch.trim();
    if name.is_empty() {
        bail!("分支名称不能为空");
    }
    if current_branch(repo_dir) == name {
        bail!("当前检出分支「{name}」不可删除");
    }
    let flag = if force { "-D" } else { "-d" };
    let out = run_git_raw(repo_dir, &["branch", flag, name])
        .with_context(|| format!("删除本地分支失败: {}", repo_dir.display()))?;
    let raw = combine_output(&out);
    if !out.status.success() {
        bail!("删除本地分支 {name} 失败: {raw}");
    }
    Ok(first_line_or(&raw, &format!("已删除本地分支 {name}")))
}

/// 删除远端分支（执行 `git push <remote> --delete <branch>`）
pub fn delete_remote_branch(repo_dir: &Path, remote: &str, branch: &str) -> Result<String> {
    let rem = remote.trim();
    let br = branch.trim();
    if rem.is_empty() || br.is_empty() {
        bail!("Remote 与分支名称不能为空");
    }
    let bare = br
        .strip_prefix(&format!("{rem}/"))
        .unwrap_or(br);
    let out = run_git_raw(repo_dir, &["push", rem, "--delete", bare])
        .with_context(|| format!("删除远端分支失败: {}", repo_dir.display()))?;
    let raw = combine_output(&out);
    if !out.status.success() {
        bail!("删除远端分支 {rem}/{bare} 失败: {raw}");
    }
    Ok(first_line_or(&raw, &format!("已删除远端分支 {rem}/{bare}")))
}

fn collect_single_repo_commits(
    repo: &RepoGitStatus,
    query: &str,
    limit_per_repo: usize,
) -> Vec<GitCommitEntry> {
    if !repo.repo_path.is_dir() || !repo.repo_path.join(".git").exists() {
        return Vec::new();
    }
    let limit_str = limit_per_repo.clamp(5, 200).to_string();
    let Ok(out) = run_git_raw(
        &repo.repo_path,
        &[
            "log",
            "-n",
            &limit_str,
            "--pretty=format:%H%x1f%h%x1f%ct%x1f%cr%x1f%an%x1f%D%x1f%s",
        ],
    ) else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let mut list = Vec::new();
    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in stdout.lines() {
        let mut cols = line.split('\x1f');
        let Some(hash) = cols.next() else { continue };
        let Some(short_hash) = cols.next() else {
            continue;
        };
        let ts = cols.next().and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
        let rel_time = cols.next().unwrap_or("").to_string();
        let author = cols.next().unwrap_or("").to_string();
        let refs = cols.next().unwrap_or("").trim().to_string();
        let subject = cols.next().unwrap_or("").to_string();

        if !query.is_empty() {
            let matched = subject.to_lowercase().contains(query)
                || author.to_lowercase().contains(query)
                || hash.to_lowercase().contains(query)
                || short_hash.to_lowercase().contains(query)
                || repo.repo_name.to_lowercase().contains(query)
                || refs.to_lowercase().contains(query);
            if !matched {
                continue;
            }
        }

        list.push(GitCommitEntry {
            repo_name: repo.repo_name.clone(),
            repo_path: repo.repo_path.clone(),
            hash: hash.to_string(),
            short_hash: short_hash.to_string(),
            refs,
            subject,
            author,
            rel_time,
            timestamp: ts,
        });
    }
    list
}

/// 聚合收集当前工作区提交历史（Git Log）
pub fn collect_workspace_commits(
    repos: &[RepoGitStatus],
    filter_repo: Option<&str>,
    search: &str,
    limit_per_repo: usize,
) -> Vec<GitCommitEntry> {
    let query = search.trim().to_lowercase();
    let clamped_limit = limit_per_repo.clamp(5, 200);
    let targets: Vec<&RepoGitStatus> = repos
        .iter()
        .filter(|repo| filter_repo.is_none_or(|f| f == repo.repo_name))
        .collect();

    let mut all = if targets.len() <= 1 {
        targets
            .into_iter()
            .flat_map(|repo| collect_single_repo_commits(repo, &query, clamped_limit))
            .collect()
    } else {
        let workers = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(8)
            .clamp(8, 16)
            .min(targets.len());
        let chunk_size = targets.len().div_ceil(workers);
        let mut results = Vec::new();
        let query_ref = query.as_str();
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(workers);
            for chunk in targets.chunks(chunk_size) {
                handles.push(scope.spawn(move || {
                    let mut local = Vec::new();
                    for repo in chunk {
                        local.extend(collect_single_repo_commits(repo, query_ref, clamped_limit));
                    }
                    local
                }));
            }
            for h in handles {
                if let Ok(part) = h.join() {
                    results.extend(part);
                }
            }
        });
        results
    };

    all.sort_by(|a, b| {
        b.timestamp
            .cmp(&a.timestamp)
            .then_with(|| a.repo_name.cmp(&b.repo_name))
            .then_with(|| a.hash.cmp(&b.hash))
    });
    all.truncate(200);
    all
}

/// 列出指定 Commit 变更的文件列表
pub fn list_commit_files(repo_dir: &Path, commit_hash: &str) -> Result<Vec<ChangedFile>> {
    let out = run_git_raw(
        repo_dir,
        &["show", "--name-status", "--pretty=format:", commit_hash],
    )
    .with_context(|| format!("读取 Commit 文件列表失败: {commit_hash}"))?;
    if !out.status.success() {
        bail!("读取 Commit 失败: {}", combine_output(&out));
    }
    let mut files = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split('\t').collect();
        if parts.len() < 2 {
            continue;
        }
        let status = parts[0];
        let path_part = parts.last().copied().unwrap_or("").trim();
        if path_part.is_empty() {
            continue;
        }
        let kind = match status.chars().next().unwrap_or('M') {
            'A' => FileChangeKind::Added,
            'D' => FileChangeKind::Deleted,
            'R' | 'C' => FileChangeKind::Renamed,
            _ => FileChangeKind::Modified,
        };
        let orig_path = if (status.starts_with('R') || status.starts_with('C')) && parts.len() >= 3
        {
            let orig = parts[1].trim();
            (!orig.is_empty()).then(|| orig.to_string())
        } else {
            None
        };
        files.push(ChangedFile {
            rel_path: path_part.to_string(),
            kind,
            orig_path,
        });
    }
    Ok(files)
}

/// Cherry-Pick 指定提交到当前分支
pub fn cherry_pick_commit(repo_dir: &Path, commit_hash: &str) -> Result<String> {
    let out = run_git_raw(repo_dir, &["cherry-pick", "--no-edit", commit_hash])
        .with_context(|| format!("执行 git cherry-pick 失败: {commit_hash}"))?;
    let raw = combine_output(&out);
    if !out.status.success() {
        bail!("Cherry-Pick 失败: {raw}");
    }
    Ok(first_line_or(
        &raw,
        &format!("已 Cherry-Pick {commit_hash}"),
    ))
}

/// Revert 指定提交
pub fn revert_commit(repo_dir: &Path, commit_hash: &str) -> Result<String> {
    let out = run_git_raw(repo_dir, &["revert", "--no-edit", commit_hash])
        .with_context(|| format!("执行 git revert 失败: {commit_hash}"))?;
    let raw = combine_output(&out);
    if !out.status.success() {
        bail!("Revert 失败: {raw}");
    }
    Ok(first_line_or(&raw, &format!("已 Revert {commit_hash}")))
}

/// Undo Commit：软回退最近一次提交（git reset --soft HEAD~1），改动保留在工作区/暂存区
pub fn soft_reset_head_one(repo_dir: &Path) -> Result<String> {
    let out = run_git_raw(repo_dir, &["reset", "--soft", "HEAD~1"])
        .with_context(|| format!("执行 git reset --soft HEAD~1 失败: {}", repo_dir.display()))?;
    let raw = combine_output(&out);
    if !out.status.success() {
        bail!("撤销上个提交失败: {raw}");
    }
    Ok(first_line_or(&raw, "已撤销最近一次提交"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use arbiter_workspace::{BranchNamingConfig, MountedSubRepo, RepoMeta, WorktreeSpec};
    use std::collections::HashMap;
    use uuid::Uuid;

    #[test]
    fn resolve_workspace_repo_targets_preserves_origin_repo_path() {
        let project_id = Uuid::new_v4();
        let origin_path = PathBuf::from("/tmp/root/svc-a");
        let wt_path = PathBuf::from("/tmp/root/.worktrees/feat/svc-a");
        let project = RootProject {
            id: project_id,
            name: "root".to_string(),
            root_path: PathBuf::from("/tmp/root"),
            discovered_repos: vec![RepoMeta {
                name: "svc-a".to_string(),
                rel_path: PathBuf::from("svc-a"),
                abs_path: origin_path.clone(),
                default_branch: "main".to_string(),
            }],
            repo_base_branches: HashMap::new(),
            spec_hub: None,
            branch_naming: BranchNamingConfig::default(),
            commit_template: None,
        };
        let ws = Workspace {
            id: Uuid::new_v4(),
            project_id,
            name: "feat".to_string(),
            kind: WorkspaceKind::Physical {
                path: PathBuf::from("/tmp/root/.worktrees/feat"),
                worktree_spec: Some(WorktreeSpec {
                    branch_name: "feat".to_string(),
                    change_slug: None,
                    change_id: None,
                    primary_repo: None,
                    ref_repos: Vec::new(),
                    mounted_repos: vec![
                        MountedSubRepo {
                            repo_name: "svc-a".to_string(),
                            origin_repo_path: origin_path.clone(),
                            worktree_path: wt_path.clone(),
                            branch: "feat".to_string(),
                            is_spec_hub: false,
                            spec_change_slug: None,
                            base_branch: None,
                            base_origin: None,
                        },
                        MountedSubRepo {
                            repo_name: "svc-b".to_string(),
                            origin_repo_path: PathBuf::new(),
                            worktree_path: PathBuf::from("/tmp/root/.worktrees/feat/svc-b"),
                            branch: "feat".to_string(),
                            is_spec_hub: false,
                            spec_change_slug: None,
                            base_branch: None,
                            base_origin: None,
                        },
                    ],
                }),
            },
            is_default: false,
            system_prompt: String::new(),
            created_at: 0,
        };

        let targets = resolve_workspace_repo_targets(&project, &ws);
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].repo_name, "svc-a");
        assert_eq!(targets[0].repo_path, wt_path);
        assert_eq!(targets[0].origin_repo_path, origin_path);
        assert_eq!(targets[0].base_branch, "main");
        assert!(targets[0].is_worktree);

        assert_eq!(targets[1].repo_name, "svc-b");
        assert_eq!(
            targets[1].origin_repo_path,
            PathBuf::from("/tmp/root/.worktrees/feat/svc-b")
        );
        assert_eq!(targets[1].base_branch, "master");
    }

    struct TempGitRepo {
        dir: PathBuf,
    }

    impl TempGitRepo {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("arbiter-git-test-{}", Uuid::new_v4()));
            fs::create_dir_all(&dir).unwrap();
            let repo = Self { dir };
            repo.git(&["init", "-b", "main"]);
            repo.git(&["config", "user.name", "Arbiter Test"]);
            repo.git(&["config", "user.email", "arbiter@example.com"]);
            repo
        }

        fn path(&self) -> &Path {
            &self.dir
        }

        fn git(&self, args: &[&str]) -> String {
            let out = run_git_raw(&self.dir, args).unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                combine_output(&out)
            );
            String::from_utf8_lossy(&out.stdout).to_string()
        }

        fn write(&self, rel: &str, content: &str) {
            let p = self.dir.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(p, content).unwrap();
        }

        fn partial_index_leftovers(&self) -> Vec<String> {
            let git_dir = resolve_git_dir(&self.dir).unwrap();
            fs::read_dir(git_dir)
                .unwrap()
                .filter_map(|e| e.ok())
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|name| name.starts_with("arbiter-partial-index-"))
                .collect()
        }
    }

    impl Drop for TempGitRepo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn partial_commit_preserves_other_staged_files() {
        let repo = TempGitRepo::new();
        repo.write("A.txt", "a1\n");
        repo.write("B.txt", "b1\n");
        repo.git(&["add", "A.txt", "B.txt"]);
        repo.git(&["commit", "-m", "init"]);

        // 预置已暂存 A.txt + 工作区修改 B.txt + 未跟踪 C.txt
        repo.write("A.txt", "a2-staged\n");
        repo.git(&["add", "A.txt"]);
        repo.write("B.txt", "b2-worktree\n");
        repo.write("C.txt", "c1-untracked\n");

        let selected = vec!["B.txt".to_string(), "C.txt".to_string()];
        commit_selected_changes(repo.path(), "feat: partial B and C", Some(&selected)).unwrap();

        let committed_files: Vec<String> = repo
            .git(&["show", "--name-only", "--pretty=format:", "HEAD"])
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(ToString::to_string)
            .collect();
        assert_eq!(committed_files, vec!["B.txt", "C.txt"]);

        let still_staged = repo.git(&["diff", "--cached", "--name-only"]);
        assert_eq!(still_staged.trim(), "A.txt");
        assert!(repo.partial_index_leftovers().is_empty());
    }

    #[test]
    fn partial_commit_on_unborn_branch_preserves_unselected_staged_file() {
        let repo = TempGitRepo::new();
        repo.write("A.txt", "a1-staged\n");
        repo.git(&["add", "A.txt"]);
        repo.write("B.txt", "b1\n");

        let selected = vec!["B.txt".to_string()];
        commit_selected_changes(repo.path(), "init B only", Some(&selected)).unwrap();

        assert!(head_short_sha(repo.path()).is_some());
        let committed_files = repo.git(&["show", "--name-only", "--pretty=format:", "HEAD"]);
        assert_eq!(committed_files.trim(), "B.txt");

        let still_staged = repo.git(&["diff", "--cached", "--name-only"]);
        assert_eq!(still_staged.trim(), "A.txt");
        assert!(repo.partial_index_leftovers().is_empty());
    }

    #[test]
    fn partial_commit_handles_renamed_file_with_orig_path() {
        let repo = TempGitRepo::new();
        repo.write("old_name.txt", "rename-content\n");
        repo.write("other.txt", "other-1\n");
        repo.git(&["add", "old_name.txt", "other.txt"]);
        repo.git(&["commit", "-m", "base"]);

        repo.git(&["mv", "old_name.txt", "new_name.txt"]);
        repo.write("other.txt", "other-2-staged\n");
        repo.git(&["add", "other.txt"]);

        let scanned = scan_repo_status(repo.path()).unwrap();
        let renamed = scanned
            .iter()
            .find(|f| f.rel_path == "new_name.txt")
            .expect("should detect renamed file");
        assert_eq!(renamed.kind, FileChangeKind::Renamed);
        assert_eq!(renamed.orig_path.as_deref(), Some("old_name.txt"));

        let selected = vec!["new_name.txt".to_string()];
        commit_selected_changes(repo.path(), "refactor: rename file", Some(&selected)).unwrap();

        let name_status = repo.git(&["show", "--name-status", "--pretty=format:", "HEAD"]);
        assert!(name_status.contains("R100\told_name.txt\tnew_name.txt"));

        let still_staged = repo.git(&["diff", "--cached", "--name-only"]);
        assert_eq!(still_staged.trim(), "other.txt");
        assert!(repo.partial_index_leftovers().is_empty());
    }

    #[test]
    fn partial_commit_rejects_merge_cherry_pick_revert_and_empty_selection() {
        let repo = TempGitRepo::new();
        repo.write("A.txt", "a1\n");
        repo.git(&["add", "A.txt"]);
        repo.git(&["commit", "-m", "init"]);
        repo.write("A.txt", "a2\n");

        let empty: Vec<String> = Vec::new();
        let empty_err = commit_selected_changes(repo.path(), "empty", Some(&empty)).unwrap_err();
        assert!(empty_err.to_string().contains("至少勾选"));

        let git_dir = resolve_git_dir(repo.path()).unwrap();
        let head_sha = repo.git(&["rev-parse", "HEAD"]);
        for state_file in ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"] {
            let marker = git_dir.join(state_file);
            fs::write(&marker, head_sha.trim()).unwrap();
            let err = commit_selected_changes(
                repo.path(),
                "should fail",
                Some(&["A.txt".to_string()]),
            )
            .unwrap_err();
            assert!(
                err.to_string().contains(state_file),
                "expected error mentioning {state_file}, got: {err}"
            );
            fs::remove_file(&marker).unwrap();
        }
    }

    #[test]
    fn partial_commit_failure_leaves_real_index_intact_and_cleans_temp_index() {
        let repo = TempGitRepo::new();
        repo.write("A.txt", "a1\n");
        repo.write("B.txt", "b1\n");
        repo.git(&["add", "A.txt", "B.txt"]);
        repo.git(&["commit", "-m", "init"]);

        repo.write("A.txt", "a2-staged\n");
        repo.git(&["add", "A.txt"]);

        // 1) 无有效变更报错且清理临时索引
        let no_change_err =
            commit_selected_changes(repo.path(), "noop", Some(&["B.txt".to_string()])).unwrap_err();
        assert!(no_change_err.to_string().contains("没有可提交的变更"));
        assert!(repo.partial_index_leftovers().is_empty());
        assert_eq!(repo.git(&["diff", "--cached", "--name-only"]).trim(), "A.txt");

        // 2) pre-commit hook 失败时真实索引不破坏且无临时索引残留
        repo.write("B.txt", "b2-modified\n");
        let git_dir = resolve_git_dir(repo.path()).unwrap();
        let hook_path = git_dir.join("hooks").join("pre-commit");
        fs::create_dir_all(hook_path.parent().unwrap()).unwrap();
        fs::write(&hook_path, "#!/bin/sh\necho 'hook blocked' >&2\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&hook_path).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&hook_path, perms).unwrap();
        }

        let hook_err = commit_selected_changes(
            repo.path(),
            "blocked by hook",
            Some(&["B.txt".to_string()]),
        )
        .unwrap_err();
        assert!(hook_err.to_string().contains("hook blocked"));
        assert!(repo.partial_index_leftovers().is_empty());
        assert_eq!(repo.git(&["diff", "--cached", "--name-only"]).trim(), "A.txt");
        assert_eq!(
            repo.git(&["status", "--porcelain"]),
            "M  A.txt\n M B.txt\n"
        );
    }

    #[test]
    fn git_remote_upstream_sha_and_unpushed_fallback_helpers() {
        let repo = TempGitRepo::new();
        assert_eq!(head_short_sha(repo.path()), None);
        assert!(!has_origin_remote(repo.path()));
        assert!(!has_upstream(repo.path()));
        assert_eq!(count_unpushed_commits_fallback(repo.path(), "main"), 0);

        repo.write("README.md", "hello\n");
        repo.git(&["add", "README.md"]);
        repo.git(&["commit", "-m", "init"]);

        let sha = head_short_sha(repo.path()).expect("HEAD should exist");
        assert!(!sha.is_empty());

        // 兼容非 origin 远端名（如 upstream）
        let bare = std::env::temp_dir().join(format!("arbiter-git-bare-{}", Uuid::new_v4()));
        fs::create_dir_all(&bare).unwrap();
        let bare_out = Command::new("git")
            .arg("init")
            .arg("--bare")
            .arg(&bare)
            .output()
            .unwrap();
        assert!(bare_out.status.success());

        repo.git(&["remote", "add", "upstream", bare.to_str().unwrap()]);
        assert!(has_origin_remote(repo.path()));
        assert!(!has_upstream(repo.path()));

        // 新建分支无 @{upstream} 时回退计算 base_branch..HEAD 提交数
        repo.git(&["checkout", "-b", "feat/ux"]);
        repo.write("f1.txt", "1\n");
        repo.git(&["add", "f1.txt"]);
        repo.git(&["commit", "-m", "c1"]);
        repo.write("f2.txt", "2\n");
        repo.git(&["add", "f2.txt"]);
        repo.git(&["commit", "-m", "c2"]);

        assert_eq!(count_unpushed_commits_fallback(repo.path(), "main"), 2);
        assert_eq!(count_unpushed_commits_fallback(repo.path(), ""), 0);
        assert_eq!(
            count_unpushed_commits_fallback(repo.path(), "nonexistent-branch"),
            0
        );

        let status = scan_single_repo_status(repo.path(), "arbiter", true).unwrap();
        assert_eq!(status.repo_name, "arbiter");
        assert_eq!(status.branch, "feat/ux");
        assert!(!status.is_worktree);

        // 推送并建立 @{upstream} 后，has_upstream 为 true，fallback 退回 0
        repo.git(&["push", "-u", "upstream", "feat/ux"]);
        assert!(has_upstream(repo.path()));
        assert_eq!(count_unpushed_commits_fallback(repo.path(), "main"), 0);

        let _ = fs::remove_dir_all(&bare);
    }
}
