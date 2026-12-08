//! Arbiter 多子仓 Git 状态监控、行级 Diff 与 IDEA 风格版本控制动作引擎

pub mod merge;
pub use merge::*;
pub mod three_way;
pub use three_way::*;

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
            list.push(collect_single_repo_status(
                t.repo_name,
                t.repo_path,
                t.branch,
                t.is_worktree,
                t.base_branch,
                t.base_ref,
            )?);
        }
        list
    } else {
        let workers = targets.len().min(6);
        let chunk_size = targets.len().div_ceil(workers);
        let mut results: Vec<RepoGitStatus> = Vec::with_capacity(targets.len());
        let mut first_err: Option<anyhow::Error> = None;
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(workers);
            for chunk in targets.chunks(chunk_size) {
                handles.push(scope.spawn(move || {
                    let mut local = Vec::with_capacity(chunk.len());
                    for t in chunk {
                        local.push(collect_single_repo_status(
                            t.repo_name.clone(),
                            t.repo_path.clone(),
                            t.branch.clone(),
                            t.is_worktree,
                            t.base_branch.clone(),
                            t.base_ref.clone(),
                        )?);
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

pub(crate) fn run_git_raw_with_index(
    repo_dir: &Path,
    index_path: Option<&Path>,
    args: &[&str],
) -> std::io::Result<std::process::Output> {
    let mut cmd = Command::new("git");
    cmd.arg("-c")
        .arg("core.quotepath=false")
        .arg("-C")
        .arg(repo_dir);
    if let Some(idx) = index_path {
        cmd.env("GIT_INDEX_FILE", idx);
    }
    cmd.args(args).output()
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

/// 无 `@{upstream}` 时以 `<base_ref>..HEAD` 回退统计未推送本地提交数
pub fn count_unpushed_commits_fallback(repo_dir: &Path, base_ref: &str) -> usize {
    if has_upstream(repo_dir) {
        return 0;
    }
    let base = base_ref.trim();
    if base.is_empty() || base.starts_with('-') {
        return 0;
    }
    let resolved_base = if base.starts_with("refs/") {
        if commit_ref_exists(repo_dir, base) {
            base.to_string()
        } else {
            return 0;
        }
    } else if commit_ref_exists(repo_dir, base) {
        base.to_string()
    } else {
        let origin_ref = format!("refs/remotes/origin/{base}");
        if commit_ref_exists(repo_dir, &origin_ref) {
            origin_ref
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
                matched.into_iter().next().unwrap()
            } else {
                return 0;
            }
        }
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

pub(crate) fn ref_exists(repo_dir: &Path, full_ref: &str) -> bool {
    run_git_raw(repo_dir, &["show-ref", "--verify", "--quiet", full_ref])
        .is_ok_and(|o| o.status.success())
}

pub(crate) fn is_merging(repo_dir: &Path) -> bool {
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
        return Ok(Vec::new());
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

/// 一键拉取当前仓库代码（优先使用 upstream；无 upstream 时自动 fetch 并尝试合并 origin/<当前分支>）
pub fn pull_repo(repo_dir: &Path, repo_name: &str) -> GitRepoOpOutcome {
    if !has_origin_remote(repo_dir) && !has_upstream(repo_dir) {
        return GitRepoOpOutcome {
            repo_name: repo_name.to_string(),
            success: true,
            has_conflict: false,
            summary: "无 origin 远程仓库，已跳过".to_string(),
            raw_output: String::new(),
        };
    }

    if has_upstream(repo_dir) {
        match run_git_raw(repo_dir, &["pull", "--no-edit"]) {
            Ok(out) => {
                let raw = combine_output(&out);
                let conflict = is_merging(repo_dir);
                let ok = out.status.success();
                GitRepoOpOutcome {
                    repo_name: repo_name.to_string(),
                    success: ok,
                    has_conflict: conflict,
                    summary: first_line_or(&raw, if ok { "已拉取最新" } else { "pull 失败" }),
                    raw_output: raw,
                }
            }
            Err(e) => GitRepoOpOutcome {
                repo_name: repo_name.to_string(),
                success: false,
                has_conflict: false,
                summary: format!("执行 git pull 失败: {e}"),
                raw_output: format!("{e}"),
            },
        }
    } else {
        let fetch_out = match run_git_raw(repo_dir, &["fetch", "origin", "--prune"]) {
            Ok(o) => o,
            Err(e) => {
                return GitRepoOpOutcome {
                    repo_name: repo_name.to_string(),
                    success: false,
                    has_conflict: false,
                    summary: format!("执行 git fetch 失败: {e}"),
                    raw_output: format!("{e}"),
                };
            }
        };
        let mut raw = combine_output(&fetch_out);
        if !fetch_out.status.success() {
            return GitRepoOpOutcome {
                repo_name: repo_name.to_string(),
                success: false,
                has_conflict: false,
                summary: first_line_or(&raw, "git fetch 失败"),
                raw_output: raw,
            };
        }

        let cur = current_branch(repo_dir);
        let remote_branch = format!("origin/{cur}");
        let remote_ref = format!("refs/remotes/{remote_branch}");
        if ref_exists(repo_dir, &remote_ref) {
            match run_git_raw(repo_dir, &["merge", "--no-edit", &remote_branch]) {
                Ok(m_out) => {
                    let m_raw = combine_output(&m_out);
                    if !m_raw.is_empty() {
                        if !raw.is_empty() {
                            raw.push('\n');
                        }
                        raw.push_str(&m_raw);
                    }
                    let conflict = is_merging(repo_dir);
                    let ok = m_out.status.success();
                    return GitRepoOpOutcome {
                        repo_name: repo_name.to_string(),
                        success: ok,
                        has_conflict: conflict,
                        summary: first_line_or(
                            &raw,
                            if ok {
                                "已 fetch 并合并远端同名分支"
                            } else {
                                "合并远端分支失败"
                            },
                        ),
                        raw_output: raw,
                    };
                }
                Err(e) => {
                    return GitRepoOpOutcome {
                        repo_name: repo_name.to_string(),
                        success: false,
                        has_conflict: false,
                        summary: format!("合并 {remote_branch} 失败: {e}"),
                        raw_output: format!("{e}"),
                    };
                }
            }
        }

        GitRepoOpOutcome {
            repo_name: repo_name.to_string(),
            success: true,
            has_conflict: false,
            summary: format!("已完成 fetch（当前分支 {cur} 暂无 upstream）"),
            raw_output: raw,
        }
    }
}

/// 推送当前分支（无 upstream 时自动 git push -u origin HEAD）
pub fn push_repo(repo_dir: &Path, repo_name: &str) -> GitRepoOpOutcome {
    let args: &[&str] = if has_upstream(repo_dir) {
        &["push"]
    } else {
        &["push", "-u", "origin", "HEAD"]
    };
    match run_git_raw(repo_dir, args) {
        Ok(out) => {
            let raw = combine_output(&out);
            let ok = out.status.success();
            GitRepoOpOutcome {
                repo_name: repo_name.to_string(),
                success: ok,
                has_conflict: false,
                summary: first_line_or(&raw, if ok { "推送成功" } else { "push 失败" }),
                raw_output: raw,
            }
        }
        Err(e) => GitRepoOpOutcome {
            repo_name: repo_name.to_string(),
            success: false,
            has_conflict: false,
            summary: format!("执行 git push 失败: {e}"),
            raw_output: format!("{e}"),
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
        match run_git_raw(repo_dir, &["pull", "--no-edit"]) {
            Ok(p_out) => {
                let p_raw = combine_output(&p_out);
                if !p_raw.is_empty() {
                    raw_parts.push(p_raw);
                }
                if !p_out.status.success() {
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
                };
            }
        }
    } else if has_remote && !cur.is_empty() && cur != "HEAD" {
        let cur_remote = format!("origin/{cur}");
        if ref_exists(repo_dir, &format!("refs/remotes/{cur_remote}")) {
            match run_git_raw(repo_dir, &["merge", "--no-edit", &cur_remote]) {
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
    match run_git_raw(repo_dir, &["merge", "--no-edit", &merge_target]) {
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
            }
        }
        Err(e) => GitRepoOpOutcome {
            repo_name: repo_name.to_string(),
            success: false,
            has_conflict: false,
            summary: format!("执行 git merge {merge_target} 失败: {e}"),
            raw_output: raw_parts.join("\n"),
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

fn expand_partial_commit_paths(repo_dir: &Path, paths: &[String]) -> Result<Vec<String>> {
    let status_files = scan_repo_status(repo_dir)?;
    let mut seen = std::collections::HashSet::new();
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
        if let Some(f) = status_files.iter().find(|f| f.rel_path == *raw) {
            if let Some(orig) = &f.orig_path {
                push_unique(orig.clone());
            }
            push_unique(f.rel_path.clone());
        } else if let Some(f) = status_files
            .iter()
            .find(|f| f.orig_path.as_deref() == Some(raw.as_str()))
        {
            if let Some(orig) = &f.orig_path {
                push_unique(orig.clone());
            }
            push_unique(f.rel_path.clone());
        } else {
            push_unique(raw.clone());
        }
    }
    Ok(expanded)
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

    let expanded_paths = expand_partial_commit_paths(repo_dir, paths)?;
    if expanded_paths.is_empty() {
        bail!("请至少勾选 1 个要提交的文件");
    }

    let temp_index = TempIndexGuard::new(&git_dir);
    let idx_path = temp_index.path.as_path();

    let has_head = run_git_raw(repo_dir, &["rev-parse", "--verify", "--quiet", "HEAD"])
        .is_ok_and(|o| o.status.success());
    if has_head {
        let rt_out = run_git_raw_with_index(repo_dir, Some(idx_path), &["read-tree", "HEAD"])
            .with_context(|| format!("构建临时索引失败: {}", repo_dir.display()))?;
        if !rt_out.status.success() {
            bail!("构建临时索引失败: {}", combine_output(&rt_out));
        }
    }

    let mut add_args: Vec<&str> = Vec::with_capacity(expanded_paths.len() + 3);
    add_args.push("add");
    add_args.push("-A");
    add_args.push("--");
    for p in &expanded_paths {
        add_args.push(p.as_str());
    }
    let add_out = run_git_raw_with_index(repo_dir, Some(idx_path), &add_args)
        .with_context(|| format!("执行部分 git add 失败: {}", repo_dir.display()))?;
    if !add_out.status.success() {
        bail!("git add 指定文件失败: {}", combine_output(&add_out));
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
    let mut reset_args: Vec<&str> = Vec::with_capacity(expanded_paths.len() + 3);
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
            let _ = run_git_raw(repo_dir, &["reset", "HEAD", "--", p.as_str()]);
        }
    }

    Ok(first_line_or(&raw, "提交成功"))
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
        run_git_raw(repo_dir, &["checkout", "-b", name, base])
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

/// 聚合收集当前工作区提交历史（Git Log）
pub fn collect_workspace_commits(
    repos: &[RepoGitStatus],
    filter_repo: Option<&str>,
    search: &str,
    limit_per_repo: usize,
) -> Vec<GitCommitEntry> {
    let query = search.trim().to_lowercase();
    let limit_str = limit_per_repo.clamp(5, 200).to_string();
    let mut all = Vec::new();

    for repo in repos {
        if let Some(f) = filter_repo
            && f != repo.repo_name
        {
            continue;
        }
        let Ok(out) = run_git_raw(
            &repo.repo_path,
            &[
                "log",
                "-n",
                &limit_str,
                "--pretty=format:%H%x1f%h%x1f%ct%x1f%cr%x1f%an%x1f%D%x1f%s",
            ],
        ) else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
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
                let matched = subject.to_lowercase().contains(&query)
                    || author.to_lowercase().contains(&query)
                    || short_hash.to_lowercase().contains(&query)
                    || repo.repo_name.to_lowercase().contains(&query)
                    || refs.to_lowercase().contains(&query);
                if !matched {
                    continue;
                }
            }

            all.push(GitCommitEntry {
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
    }

    all.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    all.truncate(120);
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
