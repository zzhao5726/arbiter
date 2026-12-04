use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use uuid::Uuid;

use crate::model::{MountedSubRepo, RootProject, Workspace, WorkspaceKind, WorktreeSpec};
use crate::scanner::{preserve_mounted_repo_metadata, run_git_capture, scan_worktree_container};

/// 单个子仓库挂载计划（支持按仓指定基准分支、分支名覆盖、SpecHub 标记与外部路径）
#[derive(Debug, Clone)]
pub struct RepoMountPlan {
    pub repo_query: String,
    pub base_override: Option<String>,
    pub branch_override: Option<String>,
    pub is_spec_hub: bool,
    pub origin_override: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct RemoveGuardError {
    pub repo_name: String,
    pub reasons: Vec<String>,
    pub dirty_files: Vec<String>,
    pub untracked_files: Vec<String>,
    pub unpushed_commits: usize,
    pub leftover_files: Vec<String>,
}

impl std::fmt::Display for RemoveGuardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "子仓库 {} 存在未保护变更，已拦截移除: {}",
            self.repo_name,
            self.reasons.join("; ")
        )
    }
}

impl std::error::Error for RemoveGuardError {}

/// 在 RootProject 下新建一个多子仓 Worktree 容器工作区，并可选立即挂载初始子仓库
pub fn create_worktree_workspace(
    project: &RootProject,
    name: &str,
    branch_name: Option<&str>,
    initial_repos: &[String],
    base_override: Option<&str>,
) -> Result<Workspace> {
    let plans: Vec<RepoMountPlan> = initial_repos
        .iter()
        .map(|q| RepoMountPlan {
            repo_query: q.clone(),
            base_override: base_override.map(str::to_string),
            branch_override: None,
            is_spec_hub: project
                .spec_hub
                .as_ref()
                .and_then(|h| h.repo_name.as_deref())
                == Some(q.as_str()),
            origin_override: None,
        })
        .collect();
    create_spec_worktree_workspace(project, name, None, None, branch_name, &plans)
}

/// 创建支持绑定 OpenSpec 需求元信息及按仓分支模板的 Worktree 容器工作区
pub fn create_spec_worktree_workspace(
    project: &RootProject,
    name: &str,
    change_slug: Option<&str>,
    change_id: Option<&str>,
    default_branch: Option<&str>,
    plans: &[RepoMountPlan],
) -> Result<Workspace> {
    let clean_name = name.trim();
    if clean_name.is_empty() || clean_name.contains('/') || clean_name.contains('\\') {
        bail!("工作区名称非法: {name:?}");
    }

    let container_dir = project.root_path.join(".worktrees").join(clean_name);
    fs::create_dir_all(&container_dir)
        .with_context(|| format!("创建 Worktree 容器目录失败: {}", container_dir.display()))?;

    let clean_slug = change_slug
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let clean_cid = change_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let branch = default_branch
        .or(clean_slug.as_deref())
        .unwrap_or(clean_name)
        .trim()
        .to_string();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let mut ws = Workspace {
        id: Uuid::new_v4(),
        project_id: project.id,
        name: clean_name.to_string(),
        kind: WorkspaceKind::Physical {
            path: container_dir,
            worktree_spec: Some(WorktreeSpec {
                branch_name: branch,
                change_slug: clean_slug,
                change_id: clean_cid,
                primary_repo: None,
                ref_repos: Vec::new(),
                mounted_repos: Vec::new(),
            }),
        },
        is_default: false,
        system_prompt: String::new(),
        created_at: now,
    };

    if !plans.is_empty() {
        add_sub_repos_ex(project, &mut ws, plans)?;
    }

    Ok(ws)
}

/// 向 Worktree 工作区动态挂载 1~N 个子仓库
pub fn add_sub_repos(
    project: &RootProject,
    workspace: &mut Workspace,
    repo_queries: &[String],
    base_override: Option<&str>,
) -> Result<Vec<MountedSubRepo>> {
    let plans: Vec<RepoMountPlan> = repo_queries
        .iter()
        .map(|q| RepoMountPlan {
            repo_query: q.clone(),
            base_override: base_override.map(str::to_string),
            branch_override: None,
            is_spec_hub: project
                .spec_hub
                .as_ref()
                .and_then(|h| h.repo_name.as_deref())
                == Some(q.as_str()),
            origin_override: None,
        })
        .collect();
    add_sub_repos_ex(project, workspace, &plans)
}

/// 按挂载计划向 Worktree 工作区挂载 1~N 个仓库（支持按仓模板分支名与外部 SpecHub 仓）
pub fn add_sub_repos_ex(
    project: &RootProject,
    workspace: &mut Workspace,
    plans: &[RepoMountPlan],
) -> Result<Vec<MountedSubRepo>> {
    let container_dir = match &workspace.kind {
        WorkspaceKind::Physical {
            path,
            worktree_spec: Some(_),
        } => path.clone(),
        _ => bail!(
            "工作区 {} 不是 Worktree 容器，无法挂载子仓库",
            workspace.name
        ),
    };

    let (fallback_branch, change_slug, change_id, prev_mounted) = workspace
        .worktree_spec()
        .map(|s| {
            (
                s.branch_name.clone(),
                s.change_slug.clone(),
                s.change_id.clone(),
                s.mounted_repos.clone(),
            )
        })
        .unwrap_or_else(|| (workspace.name.clone(), None, None, Vec::new()));

    let mut added = Vec::new();
    let mut plan_flags: Vec<(String, bool, Option<String>)> = Vec::new();

    for plan in plans {
        let (repo_name, origin_path, default_base) = if let Some(ext_origin) = &plan.origin_override
        {
            let name = if plan.repo_query.trim().is_empty() {
                ext_origin
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("spec-hub")
                    .to_string()
            } else {
                plan.repo_query.trim().to_string()
            };
            let base = crate::scanner::detect_default_branch(ext_origin);
            (name, ext_origin.clone(), base)
        } else {
            let repo = project.find_repo(&plan.repo_query).with_context(|| {
                format!("在根项目 {} 中未找到子仓库: {}", project.name, plan.repo_query)
            })?;
            (
                repo.name.clone(),
                repo.abs_path.clone(),
                project.resolve_base_branch(repo),
            )
        };

        let branch_name = plan
            .branch_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                if let Some(slug) = change_slug.as_deref() {
                    project.branch_naming.resolve_branch_name(
                        slug,
                        change_id.as_deref(),
                        &repo_name,
                        plan.is_spec_hub,
                    )
                } else {
                    fallback_branch.clone()
                }
            });

        plan_flags.push((repo_name.clone(), plan.is_spec_hub, change_slug.clone()));

        let dst_dir = container_dir.join(&repo_name);
        if dst_dir.exists() {
            let actual_branch = run_git_capture(&dst_dir, &["rev-parse", "--abbrev-ref", "HEAD"])
                .unwrap_or_else(|| branch_name.clone());
            added.push(MountedSubRepo {
                repo_name,
                origin_repo_path: origin_path,
                worktree_path: dst_dir,
                branch: actual_branch,
                is_spec_hub: plan.is_spec_hub,
                spec_change_slug: change_slug.clone(),
            });
            continue;
        }

        let base_branch = plan
            .base_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(default_base);

        let local_exists = run_git_capture(
            &origin_path,
            &["rev-parse", "--verify", "--quiet", &branch_name],
        )
        .is_some();

        let output = if local_exists {
            Command::new("git")
                .arg("-C")
                .arg(&origin_path)
                .args(["worktree", "add"])
                .arg(&dst_dir)
                .arg(&branch_name)
                .output()
        } else {
            Command::new("git")
                .arg("-C")
                .arg(&origin_path)
                .args(["worktree", "add", "-b", &branch_name])
                .arg(&dst_dir)
                .arg(&base_branch)
                .output()
        }
        .with_context(|| format!("执行 git worktree add 失败: {}", origin_path.display()))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!(
                "挂载子仓库 {} 失败 (origin={}, branch={}, base={}): {}",
                repo_name,
                origin_path.display(),
                branch_name,
                base_branch,
                stderr.trim()
            );
        }

        added.push(MountedSubRepo {
            repo_name,
            origin_repo_path: origin_path,
            worktree_path: dst_dir,
            branch: branch_name,
            is_spec_hub: plan.is_spec_hub,
            spec_change_slug: change_slug.clone(),
        });
    }

    let mut refreshed = scan_worktree_container(&container_dir);
    preserve_mounted_repo_metadata(project, &mut refreshed, &prev_mounted);
    for r in &mut refreshed {
        if let Some((_, is_hub, slug_opt)) = plan_flags.iter().find(|(n, _, _)| n == &r.repo_name)
        {
            if *is_hub {
                r.is_spec_hub = true;
            }
            if r.spec_change_slug.is_none() {
                r.spec_change_slug = slug_opt.clone();
            }
        }
    }
    if let Some(spec) = workspace.worktree_spec_mut() {
        spec.mounted_repos = refreshed;
    }

    Ok(added)
}

/// Worktree 清理后的本地分支处理明细
#[derive(Debug, Clone, Default)]
pub struct WorktreeCleanupReport {
    pub deleted_branches: Vec<(String, String)>,
    pub kept_branches: Vec<(String, String, String)>,
}

fn is_branch_checked_out_in_any_worktree(origin_repo_path: &Path, branch: &str) -> bool {
    let Ok(output) = Command::new("git")
        .arg("-C")
        .arg(origin_repo_path)
        .args(["worktree", "list", "--porcelain"])
        .output()
    else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let expected = format!("branch refs/heads/{branch}");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(|line| line.trim() == expected)
}

fn is_ancestor_of(origin_repo_path: &Path, branch_ref: &str, target_ref: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(origin_repo_path)
        .args(["merge-base", "--is-ancestor", branch_ref, target_ref])
        .status()
        .is_ok_and(|s| s.success())
}

fn cleanup_worktree_local_branch(
    origin_repo_path: &Path,
    branch: &str,
    force: bool,
) -> Option<Result<(), String>> {
    let name = branch.trim();
    if name.is_empty()
        || name == "HEAD"
        || matches!(name, "main" | "master" | "develop" | "dev")
        || !origin_repo_path.exists()
    {
        return None;
    }
    let default_branch = crate::scanner::detect_default_branch(origin_repo_path);
    if name == default_branch {
        return None;
    }
    let branch_ref = format!("refs/heads/{name}");
    if run_git_capture(
        origin_repo_path,
        &["rev-parse", "--verify", "--quiet", &branch_ref],
    )
    .is_none()
    {
        return None;
    }
    if is_branch_checked_out_in_any_worktree(origin_repo_path, name) {
        return None;
    }

    if force {
        let out = Command::new("git")
            .arg("-C")
            .arg(origin_repo_path)
            .args(["branch", "-D", name])
            .output();
        return match out {
            Ok(o) if o.status.success() => Some(Ok(())),
            Ok(o) => Some(Err(String::from_utf8_lossy(&o.stderr).trim().to_string())),
            Err(e) => Some(Err(e.to_string())),
        };
    }

    let safe_out = Command::new("git")
        .arg("-C")
        .arg(origin_repo_path)
        .args(["branch", "-d", name])
        .output();
    if let Ok(o) = &safe_out
        && o.status.success()
    {
        return Some(Ok(()));
    }

    // 主仓本地默认分支可能落后于 origin，若已合入远端默认分支、已推送到同名远端或已包含在远端归档分支中，仍安全清理
    let mut safe_targets = vec![
        format!("refs/remotes/origin/{default_branch}"),
        format!("refs/remotes/origin/{name}"),
        format!("refs/remotes/origin/openspec-archive/{name}"),
    ];
    if let Some(upstream_oid) = run_git_capture(
        origin_repo_path,
        &["rev-parse", "--verify", "--quiet", &format!("{name}@{{u}}")],
    ) {
        safe_targets.push(upstream_oid);
    }

    let is_safe = safe_targets.into_iter().any(|cand| {
        run_git_capture(
            origin_repo_path,
            &["rev-parse", "--verify", "--quiet", &cand],
        )
        .is_some()
            && is_ancestor_of(origin_repo_path, &branch_ref, &cand)
    });

    if is_safe {
        let out = Command::new("git")
            .arg("-C")
            .arg(origin_repo_path)
            .args(["branch", "-D", name])
            .output();
        return match out {
            Ok(o) if o.status.success() => Some(Ok(())),
            Ok(o) => Some(Err(String::from_utf8_lossy(&o.stderr).trim().to_string())),
            Err(e) => Some(Err(e.to_string())),
        };
    }

    Some(Err("存在未合并且未推送的本地提交，已保留".to_string()))
}

fn collect_repo_local_branches_to_cleanup(
    actual_branch: &str,
    recorded_branch: &str,
) -> Vec<String> {
    let mut branches: Vec<String> = Vec::new();
    let mut push_unique = |s: &str| {
        let trimmed = s.trim();
        if trimmed.is_empty() || trimmed == "HEAD" {
            return;
        }
        if !branches.iter().any(|x| x == trimmed) {
            branches.push(trimmed.to_string());
        }
    };
    for raw in [actual_branch, recorded_branch] {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "HEAD" {
            continue;
        }
        let orig = trimmed.strip_prefix("openspec-archive/").unwrap_or(trimmed);
        push_unique(orig);
        push_unique(&format!("openspec-archive/{orig}"));
        push_unique(trimmed);
    }
    branches
}

fn cleanup_repo_local_branches_batch(
    origin_repo_path: &Path,
    actual_branch: &str,
    recorded_branch: &str,
    force: bool,
) -> Vec<(String, Result<(), String>)> {
    collect_repo_local_branches_to_cleanup(actual_branch, recorded_branch)
        .into_iter()
        .filter_map(|br| {
            cleanup_worktree_local_branch(origin_repo_path, &br, force).map(|res| (br, res))
        })
        .collect()
}

/// 从 Worktree 工作区移除指定子仓库（默认执行脏工作区安全拦截）
pub fn remove_sub_repo(workspace: &mut Workspace, repo_name: &str, force: bool) -> Result<PathBuf> {
    remove_sub_repo_ex(workspace, repo_name, force).map(|(path, _)| path)
}

fn remove_sub_repo_ex(
    workspace: &mut Workspace,
    repo_name: &str,
    force: bool,
) -> Result<(PathBuf, Vec<(String, Result<(), String>)>)> {
    let container_dir = match &workspace.kind {
        WorkspaceKind::Physical {
            path,
            worktree_spec: Some(_),
        } => path.clone(),
        _ => bail!("工作区 {} 不是 Worktree 容器", workspace.name),
    };

    let target = workspace
        .worktree_spec()
        .and_then(|s| {
            s.mounted_repos
                .iter()
                .find(|r| r.repo_name == repo_name)
                .cloned()
        })
        .with_context(|| format!("Worktree {} 中未挂载子仓库: {}", workspace.name, repo_name))?;

    let actual_branch = if target.worktree_path.exists() {
        run_git_capture(&target.worktree_path, &["rev-parse", "--abbrev-ref", "HEAD"])
            .unwrap_or_else(|| target.branch.clone())
    } else {
        target.branch.clone()
    };

    if !force && target.worktree_path.exists() {
        let check = check_dirty_or_unpushed(&target.worktree_path);
        if !check.reasons.is_empty() {
            return Err(anyhow::Error::new(RemoveGuardError {
                repo_name: target.repo_name,
                reasons: check.reasons,
                dirty_files: check.dirty_files,
                untracked_files: check.untracked_files,
                unpushed_commits: check.unpushed_commits,
                leftover_files: Vec::new(),
            }));
        }
    }

    let is_standalone_repo =
        target.worktree_path.join(".git").is_dir() || target.origin_repo_path == target.worktree_path;

    let branch_results = if !target.worktree_path.exists() {
        if target.origin_repo_path.exists() {
            let _ = Command::new("git")
                .arg("-C")
                .arg(&target.origin_repo_path)
                .args(["worktree", "prune"])
                .output();
        }
        cleanup_repo_local_branches_batch(
            &target.origin_repo_path,
            &actual_branch,
            &target.branch,
            force,
        )
    } else if is_standalone_repo {
        fs::remove_dir_all(&target.worktree_path).with_context(|| {
            format!("清理子仓库目录失败: {}", target.worktree_path.display())
        })?;
        Vec::new()
    } else {
        let mut cmd = Command::new("git");
        cmd.arg("-C")
            .arg(&target.origin_repo_path)
            .args(["worktree", "remove"]);
        if force {
            cmd.args(["--force", "--force"]);
        }
        cmd.arg(&target.worktree_path);

        let output = cmd.output().with_context(|| {
            format!(
                "执行 git worktree remove 失败: {}",
                target.worktree_path.display()
            )
        })?;

        if !output.status.success() {
            if force {
                if target.worktree_path.exists() {
                    fs::remove_dir_all(&target.worktree_path).with_context(|| {
                        format!("强制清理子仓库目录失败: {}", target.worktree_path.display())
                    })?;
                }
                let _ = Command::new("git")
                    .arg("-C")
                    .arg(&target.origin_repo_path)
                    .args(["worktree", "prune"])
                    .output();
            } else if !target.worktree_path.exists() {
                let _ = Command::new("git")
                    .arg("-C")
                    .arg(&target.origin_repo_path)
                    .args(["worktree", "prune"])
                    .output();
            } else {
                let stderr = String::from_utf8_lossy(&output.stderr);
                let detail = stderr.trim();
                return Err(anyhow::Error::new(RemoveGuardError {
                    repo_name: target.repo_name,
                    reasons: vec![if detail.is_empty() {
                        format!("移除子仓库 {repo_name} 失败")
                    } else {
                        format!("git worktree remove 失败: {detail}")
                    }],
                    dirty_files: Vec::new(),
                    untracked_files: Vec::new(),
                    unpushed_commits: 0,
                    leftover_files: Vec::new(),
                }));
            }
        }
        cleanup_repo_local_branches_batch(
            &target.origin_repo_path,
            &actual_branch,
            &target.branch,
            force,
        )
    };

    let prev_mounted = workspace
        .worktree_spec()
        .map(|s| s.mounted_repos.clone())
        .unwrap_or_default();
    let mut refreshed = scan_worktree_container(&container_dir);
    for r in &mut refreshed {
        if let Some(old) = prev_mounted.iter().find(|p| p.repo_name == r.repo_name) {
            r.is_spec_hub = old.is_spec_hub;
            r.spec_change_slug = old.spec_change_slug.clone();
        }
    }
    if let Some(spec) = workspace.worktree_spec_mut() {
        spec.mounted_repos = refreshed;
    }

    Ok((target.worktree_path, branch_results))
}

/// 删除 Worktree 工作区：依次卸载所有子仓库、清理本地分支并移除容器目录（非 Worktree 直接返回 Ok）
pub fn delete_worktree_workspace(workspace: &mut Workspace, force: bool) -> Result<()> {
    delete_worktree_workspace_with_report(workspace, force).map(|_| ())
}

/// 删除 Worktree 工作区并返回已删除/保留的本地分支明细
pub fn delete_worktree_workspace_with_report(
    workspace: &mut Workspace,
    force: bool,
) -> Result<WorktreeCleanupReport> {
    let container_dir = match &workspace.kind {
        WorkspaceKind::Physical {
            path,
            worktree_spec: Some(_),
        } => path.clone(),
        _ => return Ok(WorktreeCleanupReport::default()),
    };

    if container_dir.exists() {
        let disk_mounted = scan_worktree_container(&container_dir);
        if let Some(spec) = workspace.worktree_spec_mut() {
            for disk_repo in disk_mounted {
                if !spec
                    .mounted_repos
                    .iter()
                    .any(|r| r.repo_name == disk_repo.repo_name)
                {
                    spec.mounted_repos.push(disk_repo);
                }
            }
        }
    }

    // 非强制删除前先全仓原子预检，避免多仓场景下前面仓库被删除而后面仓库触发拦截
    if !force && let Some(spec) = workspace.worktree_spec() {
        for r in &spec.mounted_repos {
            if r.worktree_path.exists() {
                let check = check_dirty_or_unpushed(&r.worktree_path);
                if !check.reasons.is_empty() {
                    return Err(anyhow::Error::new(RemoveGuardError {
                        repo_name: r.repo_name.clone(),
                        reasons: check.reasons,
                        dirty_files: check.dirty_files,
                        untracked_files: check.untracked_files,
                        unpushed_commits: check.unpushed_commits,
                        leftover_files: Vec::new(),
                    }));
                }
            }
        }
    }

    let repo_names: Vec<String> = workspace
        .worktree_spec()
        .map(|spec| {
            spec.mounted_repos
                .iter()
                .map(|r| r.repo_name.clone())
                .collect()
        })
        .unwrap_or_default();

    let mut report = WorktreeCleanupReport::default();
    for repo_name in repo_names {
        let (_, branch_results) = remove_sub_repo_ex(workspace, &repo_name, force)?;
        for (branch, res) in branch_results {
            match res {
                Ok(()) => report.deleted_branches.push((repo_name.clone(), branch)),
                Err(reason) => report.kept_branches.push((repo_name.clone(), branch, reason)),
            }
        }
    }

    if !force && container_dir.exists() {
        let mut leftover = Vec::new();
        if let Ok(entries) = fs::read_dir(&container_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if matches!(
                    name.as_str(),
                    ".DS_Store" | "Thumbs.db" | ".idea" | ".openidea"
                ) {
                    continue;
                }
                leftover.push(name);
            }
        }
        if !leftover.is_empty() {
            leftover.sort();
            let reason = format!(
                "工作区目录 {} 内仍存在 {} 个未归管文件 ({})",
                container_dir.display(),
                leftover.len(),
                summarize_items(&leftover, 3)
            );
            return Err(anyhow::Error::new(RemoveGuardError {
                repo_name: workspace.name.clone(),
                reasons: vec![reason],
                dirty_files: Vec::new(),
                untracked_files: Vec::new(),
                unpushed_commits: 0,
                leftover_files: leftover,
            }));
        }
    }

    if container_dir.exists() {
        fs::remove_dir_all(&container_dir)
            .with_context(|| format!("清理 Worktree 容器目录失败: {}", container_dir.display()))?;
    }
    Ok(report)
}

struct DirtyCheckResult {
    reasons: Vec<String>,
    dirty_files: Vec<String>,
    untracked_files: Vec<String>,
    unpushed_commits: usize,
}

fn summarize_items(items: &[String], max_preview: usize) -> String {
    if items.len() <= max_preview {
        items.join(", ")
    } else {
        format!("{} 等 {} 项", items[..max_preview].join(", "), items.len())
    }
}

fn check_dirty_or_unpushed(wt_dir: &Path) -> DirtyCheckResult {
    let mut dirty_files = Vec::new();
    let mut untracked_files = Vec::new();

    if let Ok(output) = Command::new("git")
        .arg("-C")
        .arg(wt_dir)
        .args(["status", "--porcelain"])
        .output()
        && output.status.success()
    {
        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.is_empty() {
                continue;
            }
            let bytes = line.as_bytes();
            let (code, file) = if bytes.len() >= 4
                && bytes[2] == b' '
                && line.is_char_boundary(2)
                && line.is_char_boundary(3)
            {
                (&line[..2], line[3..].to_string())
            } else {
                ("", line.trim().to_string())
            };
            if file.is_empty() {
                continue;
            }
            if code == "??" {
                untracked_files.push(file);
            } else {
                dirty_files.push(file);
            }
        }
    }

    let mut unpushed_commits = 0usize;
    if let Some(ahead) = run_git_capture(wt_dir, &["rev-list", "--count", "@{u}..HEAD"])
        && let Ok(n) = ahead.parse::<usize>()
    {
        unpushed_commits = n;
    }

    let mut reasons = Vec::new();
    if !dirty_files.is_empty() {
        reasons.push(format!(
            "存在 {} 个未提交修改 ({})",
            dirty_files.len(),
            summarize_items(&dirty_files, 3)
        ));
    }
    if !untracked_files.is_empty() {
        reasons.push(format!(
            "存在 {} 个未跟踪文件 ({})",
            untracked_files.len(),
            summarize_items(&untracked_files, 3)
        ));
    }
    if unpushed_commits > 0 {
        reasons.push(format!("存在 {unpushed_commits} 个相对上游未推送的提交"));
    }

    DirtyCheckResult {
        reasons,
        dirty_files,
        untracked_files,
        unpushed_commits,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discover_project;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4()));
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn run_git(dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("spawn git");
        assert!(
            output.status.success(),
            "git {:?} failed in {}: {}",
            args,
            dir.display(),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn init_sub_repo(dir: &Path) {
        fs::create_dir_all(dir).expect("mkdir sub repo");
        run_git(dir, &["init"]);
        run_git(dir, &["config", "user.email", "test@example.com"]);
        run_git(dir, &["config", "user.name", "Test User"]);
        fs::write(dir.join("README.md"), "init\n").expect("write README");
        run_git(dir, &["add", "README.md"]);
        run_git(dir, &["commit", "-m", "initial commit"]);
    }

    #[test]
    fn remove_guard_error_captures_dirty_and_untracked_files() {
        let tmp = TempDirGuard::new("arbiter-wt-dirty");
        let root_dir = tmp.0.join("root");
        let repo_dir = root_dir.join("sub-a");
        init_sub_repo(&repo_dir);

        let (project, _) = discover_project(&root_dir).expect("discover project");
        let mut ws = create_worktree_workspace(
            &project,
            "wt-dirty",
            Some("feat/dirty"),
            &["sub-a".to_string()],
            None,
        )
        .expect("create worktree");

        let wt_repo = root_dir.join(".worktrees").join("wt-dirty").join("sub-a");
        fs::write(wt_repo.join("README.md"), "modified\n").expect("modify tracked file");
        fs::write(wt_repo.join("scratch.txt"), "untracked\n").expect("create untracked file");

        let err = remove_sub_repo(&mut ws, "sub-a", false).expect_err("should block dirty repo");
        let guard = err
            .downcast_ref::<RemoveGuardError>()
            .expect("should downcast to RemoveGuardError");
        assert_eq!(guard.repo_name, "sub-a");
        assert_eq!(guard.dirty_files, vec!["README.md".to_string()]);
        assert_eq!(guard.untracked_files, vec!["scratch.txt".to_string()]);
        assert_eq!(guard.unpushed_commits, 0);
        assert!(guard.leftover_files.is_empty());
        assert_eq!(guard.reasons.len(), 2);

        let del_err =
            delete_worktree_workspace(&mut ws, false).expect_err("delete should block too");
        let del_guard = del_err
            .downcast_ref::<RemoveGuardError>()
            .expect("delete should propagate RemoveGuardError");
        assert_eq!(del_guard.dirty_files, vec!["README.md".to_string()]);
        assert_eq!(del_guard.untracked_files, vec!["scratch.txt".to_string()]);

        delete_worktree_workspace(&mut ws, true).expect("force delete should succeed");
        assert!(!root_dir.join(".worktrees").join("wt-dirty").exists());
    }

    #[test]
    fn remove_guard_error_captures_unpushed_commits() {
        let tmp = TempDirGuard::new("arbiter-wt-unpushed");
        let remote_dir = tmp.0.join("remote.git");
        let root_dir = tmp.0.join("root");
        let repo_dir = root_dir.join("sub-a");

        fs::create_dir_all(&remote_dir).expect("mkdir remote");
        run_git(&remote_dir, &["init", "--bare"]);

        init_sub_repo(&repo_dir);
        run_git(
            &repo_dir,
            &["remote", "add", "origin", remote_dir.to_str().unwrap()],
        );
        let branch = run_git_capture(&repo_dir, &["rev-parse", "--abbrev-ref", "HEAD"])
            .expect("detect branch");
        run_git(&repo_dir, &["push", "-u", "origin", &branch]);

        let (project, _) = discover_project(&root_dir).expect("discover project");
        let mut ws = create_worktree_workspace(
            &project,
            "wt-unpushed",
            Some("feat/unpushed"),
            &["sub-a".to_string()],
            None,
        )
        .expect("create worktree");

        let wt_repo = root_dir.join(".worktrees").join("wt-unpushed").join("sub-a");
        run_git(&wt_repo, &["config", "user.email", "test@example.com"]);
        run_git(&wt_repo, &["config", "user.name", "Test User"]);
        run_git(&wt_repo, &["push", "-u", "origin", "feat/unpushed"]);
        fs::write(wt_repo.join("README.md"), "ahead\n").expect("modify file");
        run_git(&wt_repo, &["add", "README.md"]);
        run_git(&wt_repo, &["commit", "-m", "local unpushed commit"]);

        let err = remove_sub_repo(&mut ws, "sub-a", false).expect_err("should block unpushed");
        let guard = err
            .downcast_ref::<RemoveGuardError>()
            .expect("should downcast to RemoveGuardError");
        assert_eq!(guard.repo_name, "sub-a");
        assert!(guard.dirty_files.is_empty());
        assert!(guard.untracked_files.is_empty());
        assert_eq!(guard.unpushed_commits, 1);
        assert!(guard.leftover_files.is_empty());

        remove_sub_repo(&mut ws, "sub-a", true).expect("force remove should succeed");
        delete_worktree_workspace(&mut ws, false).expect("clean container should delete");
    }

    #[test]
    fn delete_worktree_workspace_captures_leftover_files_and_force_cleans() {
        let tmp = TempDirGuard::new("arbiter-wt-leftover");
        let root_dir = tmp.0.join("root");
        let repo_dir = root_dir.join("sub-a");
        init_sub_repo(&repo_dir);

        let (project, _) = discover_project(&root_dir).expect("discover project");
        let mut ws = create_worktree_workspace(
            &project,
            "wt-leftover",
            Some("feat/leftover"),
            &["sub-a".to_string()],
            None,
        )
        .expect("create worktree");

        let container_dir = root_dir.join(".worktrees").join("wt-leftover");
        fs::write(container_dir.join("notes.tmp"), "leftover\n").expect("write leftover");
        fs::write(container_dir.join(".DS_Store"), "").expect("write ignored ds store");

        let err = delete_worktree_workspace(&mut ws, false).expect_err("should block leftover");
        let guard = err
            .downcast_ref::<RemoveGuardError>()
            .expect("should downcast to RemoveGuardError");
        assert_eq!(guard.repo_name, "wt-leftover");
        assert!(guard.dirty_files.is_empty());
        assert!(guard.untracked_files.is_empty());
        assert_eq!(guard.unpushed_commits, 0);
        assert_eq!(guard.leftover_files, vec!["notes.tmp".to_string()]);
        assert_eq!(guard.reasons.len(), 1);
        assert!(container_dir.exists());

        delete_worktree_workspace(&mut ws, true).expect("force delete should clean leftover");
        assert!(!container_dir.exists());
    }
}
