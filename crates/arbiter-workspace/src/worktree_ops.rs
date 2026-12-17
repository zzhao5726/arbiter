use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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

/// 子仓库卸载安全守卫控制选项
#[derive(Debug, Clone, Default)]
pub struct RemoveSubRepoOptions {
    pub force: bool,
    pub allow_spec_hub: bool,
    pub allow_last_business_repo: bool,
    pub clean_untracked_change_dir: Option<String>,
}

/// 子仓库移除前的就绪分级状态
#[derive(Debug, Clone)]
pub enum RepoRemoveReadiness {
    Clean,
    AutoSyncedProposalOnly,
    HasGeneratedPlanDocsOnly(Vec<String>),
    HasBusinessChanges(RemoveGuardError),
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

/// Worktree 建树结果报告（含工作区、告警与远端同名分支复用明细）
#[derive(Debug, Clone)]
pub struct CreateWorktreeReport {
    pub workspace: Workspace,
    pub warnings: Vec<String>,
    pub reused_remote_repos: Vec<String>,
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
    create_spec_worktree_workspace_with_report(
        project,
        name,
        change_slug,
        change_id,
        default_branch,
        plans,
    )
    .map(|r| r.workspace)
}

/// 创建 Worktree 容器工作区并返回含复用远端分支与告警的完整报告
pub fn create_spec_worktree_workspace_with_report(
    project: &RootProject,
    name: &str,
    change_slug: Option<&str>,
    change_id: Option<&str>,
    default_branch: Option<&str>,
    plans: &[RepoMountPlan],
) -> Result<CreateWorktreeReport> {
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

    let mut warnings = Vec::new();
    let mut reused_remote_repos = Vec::new();
    if !plans.is_empty() {
        let report = add_sub_repos_ex_with_report(project, &mut ws, plans)?;
        warnings.extend(report.warnings);
        reused_remote_repos.extend(report.reused_remote_repos);
    }

    Ok(CreateWorktreeReport {
        workspace: ws,
        warnings,
        reused_remote_repos,
    })
}

/// 子仓库挂载结果报告（含实际挂载列表与复用基准提示）
#[derive(Debug, Clone, Default)]
pub struct MountSubReposReport {
    pub mounted: Vec<MountedSubRepo>,
    pub warnings: Vec<String>,
    pub reused_remote_repos: Vec<String>,
}

const REMOTE_BRANCH_FETCH_TIMEOUT: Duration = Duration::from_secs(8);
const COMMON_BASE_BRANCH_NAMES: &[&str] = &["master", "main", "develop", "dev"];

enum RemoteBranchFetchOutcome {
    Found,
    Missing,
    Failed(String),
}

fn remote_tracking_ref_exists(origin_path: &Path, remote: &str, branch_name: &str) -> bool {
    run_git_capture(
        origin_path,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/remotes/{remote}/{branch_name}"),
        ],
    )
    .is_some()
}

/// 选择用于探测远端同名分支的候选远端：origin 优先；无 origin 且仅一个远端时选该远端；
/// 多个非 origin 远端时不盲猜网络请求，仅当恰有一个远端已有本地同名跟踪引用时选定。
fn pick_preferred_remote_for_branch_lookup(origin_path: &Path, branch_name: &str) -> Option<String> {
    let remotes = crate::list_repo_remotes_sorted(origin_path);
    if remotes.is_empty() {
        return None;
    }
    if remotes.iter().any(|r| r == "origin") {
        return Some("origin".to_string());
    }
    if remotes.len() == 1 {
        return Some(remotes[0].clone());
    }
    let mut with_local_ref: Vec<String> = remotes
        .iter()
        .filter(|remote| {
            remote_tracking_ref_exists(origin_path, remote.as_str(), branch_name)
        })
        .cloned()
        .collect();
    if with_local_ref.len() == 1 {
        with_local_ref.pop()
    } else {
        None
    }
}

fn fetch_failure_is_remote_unavailable(lower: &str) -> bool {
    [
        "could not resolve host",
        "unable to access",
        "could not read from remote repository",
        "authentication failed",
        "permission denied",
        "terminal prompts disabled",
        "could not read username",
        "could not read password",
        "invalid username or password",
        "authorization failed",
        "access denied",
        "host key verification failed",
        "repository not found",
        "does not appear to be a git repository",
        "not a git repository",
        "connection refused",
        "connection timed out",
        "operation timed out",
        "network is unreachable",
        "nodename nor servname",
        "name or service not known",
        "returned error: 401",
        "returned error: 403",
        "returned error: 404",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// 仅当 stderr 明确点名“找不到的目标 ref”（如 `fatal: couldn't find remote ref refs/heads/<branch>`）
/// 才判定远端目标分支缺失；通用 `not found`（如 `remote: Repository not found.` 与
/// `fatal: repository ... not found`）属于仓库不可见、鉴权或不确定错误，必须走 Failed
/// 以保留本地缓存引用并告警。
fn fetch_failure_reports_missing_target_ref(stderr_text: &str, branch_name: &str) -> bool {
    const MISSING_REF_MARKERS: &[&str] = &[
        "couldn't find remote ref",
        "could not find remote ref",
        "unable to find remote ref",
        "no such ref",
    ];
    let branch_name = branch_name.trim();
    if branch_name.is_empty() {
        return false;
    }
    let target_ref = format!("refs/heads/{branch_name}");
    stderr_text.lines().any(|line| {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        MISSING_REF_MARKERS.iter().any(|marker| {
            let Some(idx) = lower.find(marker) else {
                return false;
            };
            let rest = trimmed[idx + marker.len()..].trim();
            let reported = rest
                .trim_start_matches(|c: char| matches!(c, ':' | '`' | '\'' | '"'))
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches(|c: char| matches!(c, '`' | '\'' | '"' | ',' | ';'));
            reported == target_ref || reported == branch_name
        })
    })
}

/// 非交互定向拉取远端同名分支（8s 超时主动终止子进程，`+` refspec 兼容强推覆盖）。
fn fetch_remote_branch_with_timeout(
    origin_path: &Path,
    remote: &str,
    branch_name: &str,
) -> RemoteBranchFetchOutcome {
    let refspec = format!("+refs/heads/{branch_name}:refs/remotes/{remote}/{branch_name}");
    let mut child = match Command::new("git")
        .arg("-C")
        .arg(origin_path)
        .args(["fetch", "--no-tags", "--quiet", remote, &refspec])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(err) => return RemoteBranchFetchOutcome::Failed(format!("启动 git fetch 失败: {err}")),
    };

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if start.elapsed() >= REMOTE_BRANCH_FETCH_TIMEOUT {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let Some(status) = status else {
        return RemoteBranchFetchOutcome::Failed(format!(
            "拉取远端分支超时（{}s）",
            REMOTE_BRANCH_FETCH_TIMEOUT.as_secs()
        ));
    };

    let mut stderr_text = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        stderr_text = String::from_utf8_lossy(&buf).to_string();
    }

    if status.success() {
        if remote_tracking_ref_exists(origin_path, remote, branch_name) {
            return RemoteBranchFetchOutcome::Found;
        }
        return RemoteBranchFetchOutcome::Failed(format!(
            "git fetch 成功但未生成远端跟踪引用 refs/remotes/{remote}/{branch_name}"
        ));
    }

    let lower = stderr_text.to_lowercase();
    if fetch_failure_is_remote_unavailable(&lower) {
        let detail = stderr_text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("网络/鉴权/仓库不可见错误");
        return RemoteBranchFetchOutcome::Failed(detail.to_string());
    }
    if fetch_failure_reports_missing_target_ref(&stderr_text, branch_name) {
        return RemoteBranchFetchOutcome::Missing;
    }
    let detail = stderr_text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("git fetch 失败");
    RemoteBranchFetchOutcome::Failed(detail.to_string())
}

fn is_same_name_remote_tracking_ref(origin_path: &Path, git_ref: &str, branch_name: &str) -> bool {
    let Some(rest) = git_ref.trim().strip_prefix("refs/remotes/") else {
        return false;
    };
    let remotes = crate::list_repo_remotes_sorted(origin_path);
    for remote in &remotes {
        if let Some(short) = rest
            .strip_prefix(remote.as_str())
            .and_then(|s| s.strip_prefix('/'))
            && short == branch_name
        {
            return true;
        }
    }
    if remotes.is_empty()
        && let Some((_remote, short)) = rest.split_once('/')
    {
        return short == branch_name;
    }
    false
}

fn git_config_get_all_values(origin_path: &Path, key: &str) -> Vec<String> {
    run_git_capture(origin_path, &["config", "--get-all", key])
        .map(|raw| {
            raw.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// 当前实际生效的单值（与 `git config --get` 语义一致：取最后生效值/作用域覆盖结果）
fn git_config_get_effective_value(origin_path: &Path, key: &str) -> Option<String> {
    run_git_capture(origin_path, &["config", "--get", key])
        .map(|raw| raw.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn run_git_status_ok(origin_path: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(origin_path)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn merge_ref_short_name(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix("refs/heads/")
        .unwrap_or(trimmed)
        .to_string()
}

/// 复用已有 Worktree 目录或本地分支后，自动修复误跟踪基线或本地 `.` 的异名污染上游（非致命）
fn heal_worktree_polluted_upstream(
    origin_path: &Path,
    repo_name: &str,
    actual_branch: &str,
    prev_base_branch: Option<&str>,
    explicit_base: Option<&str>,
    default_base: &str,
    warnings: &mut Vec<String>,
) {
    let branch = actual_branch.trim();
    if branch.is_empty() || branch == "HEAD" {
        return;
    }
    let remote_key = format!("branch.{branch}.remote");
    let merge_key = format!("branch.{branch}.merge");
    // 决策读取跨作用域全量配置，避免本地同名 merge 遮蔽外层追加的异名 merge；
    // 生效单值用于判断 remote 是否为 "."（与 git config --get 语义一致）。
    let configured_remotes = git_config_get_all_values(origin_path, &remote_key);
    let configured_merges = git_config_get_all_values(origin_path, &merge_key);
    let effective_remote_value = git_config_get_effective_value(origin_path, &remote_key);
    if configured_merges.is_empty() {
        return;
    }
    let mismatched_merges: Vec<String> = configured_merges
        .iter()
        .map(|m| merge_ref_short_name(m))
        .filter(|short| !short.is_empty() && short != branch)
        .collect();
    let remote_is_local_dot = effective_remote_value.as_deref() == Some(".");
    if mismatched_merges.is_empty() && !remote_is_local_dot {
        return;
    }

    let mut known_bases: Vec<String> = Vec::new();
    for candidate in [
        prev_base_branch,
        explicit_base,
        Some(default_base),
    ] {
        if let Some(raw) = candidate.map(str::trim).filter(|s| !s.is_empty()) {
            known_bases.push(raw.to_string());
            let short = crate::normalize_branch_short_name(raw, Some(origin_path));
            if !short.is_empty() && short != raw {
                known_bases.push(short);
            }
        }
    }
    if let Some(origin_head) = run_git_capture(
        origin_path,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    ) {
        let raw = origin_head.trim();
        if !raw.is_empty() {
            known_bases.push(raw.to_string());
            let short = crate::normalize_branch_short_name(raw, Some(origin_path));
            if !short.is_empty() && short != raw {
                known_bases.push(short);
            }
        }
    }

    let hits_known_base = mismatched_merges.iter().any(|short| {
        known_bases.iter().any(|b| b == short)
            || COMMON_BASE_BRANCH_NAMES.contains(&short.as_str())
    });
    if !(hits_known_base || remote_is_local_dot) {
        return;
    }

    let all_remotes = crate::list_repo_remotes_sorted(origin_path);
    let target_remote = effective_remote_value
        .as_deref()
        .map(str::trim)
        .filter(|remote| {
            !remote.is_empty()
                && *remote != "."
                && all_remotes.iter().any(|x| x.as_str() == *remote)
        })
        .map(ToString::to_string)
        .or_else(|| {
            // 生效目标不可用（如 "." 或无效远端）时，仅唯一远端可无歧义兜底；
            // 多远端无法确认目标则跳过自愈，绝不盲选 origin 或第一个远端。
            if all_remotes.len() == 1 {
                all_remotes.first().cloned()
            } else {
                None
            }
        });
    let Some(target_remote) = target_remote else {
        warnings.push(format!(
            "子仓库 {repo_name} 分支 {branch} 检测到指向异名基线的上游跟踪配置，但目标远端不明确，已跳过自动自愈"
        ));
        return;
    };
    let tracking_remote = Some(target_remote.as_str())
        .filter(|remote| {
            let tracking_ref = format!("refs/remotes/{remote}/{branch}");
            run_git_capture(
                origin_path,
                &["rev-parse", "--verify", "--quiet", &tracking_ref],
            )
            .is_some()
        })
        .map(str::to_string);
    let mut rebound_remote: Option<String> = None;
    if let Some(remote) = tracking_remote.as_deref() {
        let tracking_ref = format!("refs/remotes/{remote}/{branch}");
        let _ = run_git_status_ok(origin_path, &["config", "--local", "--unset-all", &merge_key]);
        if run_git_status_ok(
            origin_path,
            &[
                "branch",
                &format!("--set-upstream-to={tracking_ref}"),
                branch,
            ],
        ) {
            rebound_remote = Some(remote.to_string());
        }
    }
    let unset_ok = if rebound_remote.is_none() {
        let unset_upstream_ok =
            run_git_status_ok(origin_path, &["branch", "--unset-upstream", branch]);
        let _ = run_git_status_ok(origin_path, &["config", "--local", "--unset-all", &merge_key]);
        let remote_clean_ok = if unset_upstream_ok {
            true
        } else {
            run_git_status_ok(
                origin_path,
                &[
                    "config",
                    "--local",
                    "--unset-all",
                    &format!("branch.{branch}.remote"),
                ],
            )
        };
        unset_upstream_ok || remote_clean_ok
    } else {
        true
    };

    let effective_remote_after = git_config_get_effective_value(origin_path, &remote_key);
    let effective_merges_after = git_config_get_all_values(origin_path, &merge_key);
    let still_mismatched = effective_merges_after.iter().any(|raw| {
        let short = merge_ref_short_name(raw);
        !short.is_empty() && short != branch
    });
    let still_polluted = effective_remote_after.as_deref() == Some(".") || still_mismatched;
    let action = if still_polluted {
        format!(
            "实际生效上游仍受外层配置污染（未修复：remote={}，merge={}），请手动检查 Git 配置来源",
            effective_remote_after.as_deref().unwrap_or("未配置"),
            if effective_merges_after.is_empty() {
                "未配置".to_string()
            } else {
                effective_merges_after.join(",")
            }
        )
    } else if let Some(remote) = rebound_remote {
        format!("已自动改绑上游至 {remote}/{branch}")
    } else if unset_ok {
        "已自动清除污染上游".to_string()
    } else {
        "尝试清理污染上游失败，请手动检查 Git 分支跟踪配置".to_string()
    };
    let remote_desc = if configured_remotes.is_empty() {
        "未配置".to_string()
    } else {
        configured_remotes.join(",")
    };
    warnings.push(format!(
        "子仓库 {repo_name} 分支 {branch} 检测到指向异名基线的上游跟踪配置（remote={remote_desc}），{action}"
    ));
}

/// 向 Worktree 工作区动态挂载 1~N 个子仓库
pub fn add_sub_repos(
    project: &RootProject,
    workspace: &mut Workspace,
    repo_queries: &[String],
    base_override: Option<&str>,
) -> Result<Vec<MountedSubRepo>> {
    add_sub_repos_with_report(project, workspace, repo_queries, base_override).map(|r| r.mounted)
}

/// 向 Worktree 工作区动态挂载 1~N 个子仓库并返回挂载报告
pub fn add_sub_repos_with_report(
    project: &RootProject,
    workspace: &mut Workspace,
    repo_queries: &[String],
    base_override: Option<&str>,
) -> Result<MountSubReposReport> {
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
    add_sub_repos_ex_with_report(project, workspace, &plans)
}

/// 按挂载计划向 Worktree 工作区挂载 1~N 个仓库（支持按仓模板分支名与外部 SpecHub 仓）
pub fn add_sub_repos_ex(
    project: &RootProject,
    workspace: &mut Workspace,
    plans: &[RepoMountPlan],
) -> Result<Vec<MountedSubRepo>> {
    add_sub_repos_ex_with_report(project, workspace, plans).map(|r| r.mounted)
}

/// 按挂载计划向 Worktree 工作区挂载 1~N 个仓库并返回完整挂载报告（含复用基准提示）
pub fn add_sub_repos_ex_with_report(
    project: &RootProject,
    workspace: &mut Workspace,
    plans: &[RepoMountPlan],
) -> Result<MountSubReposReport> {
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
    let mut warnings = Vec::new();
    let mut reused_remote_repos = Vec::new();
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

        let explicit_base = plan
            .base_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let (prev_base_branch, prev_base_origin) = prev_mounted
            .iter()
            .find(|p| p.repo_name == repo_name)
            .filter(|p| p.base_branch.is_some())
            .map(|p| (p.base_branch.clone(), p.base_origin.clone()))
            .unwrap_or((None, None));

        let dst_dir = container_dir.join(&repo_name);
        if dst_dir.exists() {
            if let Some(base) = explicit_base.as_deref() {
                warnings.push(format!(
                    "子仓库 {repo_name} 复用已有本地分支，未应用新建基准 {base}；请在归档步骤 2 确认目标分支"
                ));
            }
            let actual_branch = run_git_capture(&dst_dir, &["rev-parse", "--abbrev-ref", "HEAD"])
                .unwrap_or_else(|| branch_name.clone());
            heal_worktree_polluted_upstream(
                &origin_path,
                &repo_name,
                &actual_branch,
                prev_base_branch.as_deref(),
                explicit_base.as_deref(),
                &default_base,
                &mut warnings,
            );
            added.push(MountedSubRepo {
                repo_name,
                origin_repo_path: origin_path,
                worktree_path: dst_dir,
                branch: actual_branch,
                is_spec_hub: plan.is_spec_hub,
                spec_change_slug: change_slug.clone(),
                base_branch: prev_base_branch,
                base_origin: prev_base_origin,
            });
            continue;
        }

        let local_branch_ref = format!("refs/heads/{branch_name}");
        let local_exists = run_git_capture(
            &origin_path,
            &["rev-parse", "--verify", "--quiet", &local_branch_ref],
        )
        .is_some();

        let (recorded_base_branch, recorded_base_origin) = if local_exists {
            let output = Command::new("git")
                .arg("-C")
                .arg(&origin_path)
                .args(["worktree", "add"])
                .arg(&dst_dir)
                .arg(&branch_name)
                .output()
                .with_context(|| format!("执行 git worktree add 失败: {}", origin_path.display()))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                bail!(
                    "挂载子仓库 {} 失败 (origin={}, branch={}): {}",
                    repo_name,
                    origin_path.display(),
                    branch_name,
                    stderr.trim()
                );
            }
            if let Some(base) = explicit_base.as_deref() {
                warnings.push(format!(
                    "子仓库 {repo_name} 复用已有本地分支，未应用新建基准 {base}；请在归档步骤 2 确认目标分支"
                ));
            }
            heal_worktree_polluted_upstream(
                &origin_path,
                &repo_name,
                &branch_name,
                prev_base_branch.as_deref(),
                explicit_base.as_deref(),
                &default_base,
                &mut warnings,
            );
            (prev_base_branch, prev_base_origin)
        } else {
            let mut reused_remote: Option<String> = None;
            let mut missing_same_name_remote: Option<String> = None;
            if let Some(remote) =
                pick_preferred_remote_for_branch_lookup(&origin_path, &branch_name)
            {
                let cached_exists =
                    remote_tracking_ref_exists(&origin_path, &remote, &branch_name);
                match fetch_remote_branch_with_timeout(&origin_path, &remote, &branch_name) {
                    RemoteBranchFetchOutcome::Found => {
                        reused_remote = Some(remote);
                    }
                    RemoteBranchFetchOutcome::Missing => {
                        // 远端可达但明确无此分支：清理陈旧远端跟踪引用，严禁复活或检出旧提交。
                        let stale_ref = format!("refs/remotes/{remote}/{branch_name}");
                        let _ = run_git_capture(&origin_path, &["update-ref", "-d", &stale_ref]);
                        missing_same_name_remote = Some(remote);
                    }
                    RemoteBranchFetchOutcome::Failed(err) => {
                        if cached_exists {
                            warnings.push(format!(
                                "子仓库 {repo_name} 无法访问远端 {remote}（{err}），已降级复用本地缓存的远端跟踪分支 {remote}/{branch_name}"
                            ));
                            reused_remote = Some(remote);
                        } else {
                            warnings.push(format!(
                                "子仓库 {repo_name} 无法访问远端 {remote}（{err}），且本地无缓存的 {remote}/{branch_name}，将按基准分支新建"
                            ));
                        }
                    }
                }
            }

            if let Some(remote) = reused_remote {
                let tracking_ref = format!("refs/remotes/{remote}/{branch_name}");
                let output = Command::new("git")
                    .arg("-C")
                    .arg(&origin_path)
                    .args(["worktree", "add", "--track", "-b", &branch_name])
                    .arg(&dst_dir)
                    .arg(&tracking_ref)
                    .output()
                    .with_context(|| {
                        format!("执行 git worktree add 失败: {}", origin_path.display())
                    })?;
                if !output.status.success() {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    bail!(
                        "挂载子仓库 {} 失败 (origin={}, branch={}, remote_ref={}): {}",
                        repo_name,
                        origin_path.display(),
                        branch_name,
                        tracking_ref,
                        stderr.trim()
                    );
                }
                if let Some(base) = explicit_base.as_deref() {
                    let short_form = format!("{remote}/{branch_name}");
                    if base != short_form.as_str() && base != tracking_ref.as_str() {
                        warnings.push(format!(
                            "子仓库 {repo_name} 已复用远端分支 {remote}/{branch_name}，未应用新建基准 {base}；请在归档步骤 2 确认目标分支"
                        ));
                    }
                }
                reused_remote_repos.push(format!("{repo_name} ({remote}/{branch_name})"));
                (prev_base_branch, prev_base_origin)
            } else {
                let mut raw_base = explicit_base
                    .as_deref()
                    .unwrap_or(default_base.as_str())
                    .to_string();
                // 远端已明确无同名分支时，即使显式基准指向该缺失远端分支也回退默认基准，避免复活旧引用。
                if let Some(missing_remote) = missing_same_name_remote.as_deref() {
                    let raw_trimmed = raw_base.trim();
                    let names_missing_ref = raw_trimmed == branch_name.as_str()
                        || raw_trimmed == format!("{missing_remote}/{branch_name}")
                        || raw_trimmed == format!("refs/remotes/{missing_remote}/{branch_name}");
                    if names_missing_ref {
                        raw_base = default_base.clone();
                    }
                }
                let resolved =
                    crate::resolve_worktree_base_ref(&origin_path, raw_base.as_str())?;
                let no_track = missing_same_name_remote.is_some()
                    || !is_same_name_remote_tracking_ref(
                        &origin_path,
                        &resolved.git_ref,
                        &branch_name,
                    );
                let mut args: Vec<&str> = vec!["worktree", "add"];
                if no_track {
                    args.push("--no-track");
                }
                args.push("-b");
                args.push(&branch_name);
                let output = Command::new("git")
                    .arg("-C")
                    .arg(&origin_path)
                    .args(&args)
                    .arg(&dst_dir)
                    .arg(&resolved.git_ref)
                    .output()
                    .with_context(|| {
                        format!("执行 git worktree add 失败: {}", origin_path.display())
                    })?;
                if !output.status.success() {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    bail!(
                        "挂载子仓库 {} 失败 (origin={}, branch={}, base={}): {}",
                        repo_name,
                        origin_path.display(),
                        branch_name,
                        resolved.git_ref,
                        stderr.trim()
                    );
                }
                (resolved.short_branch, resolved.origin)
            }
        };

        added.push(MountedSubRepo {
            repo_name,
            origin_repo_path: origin_path,
            worktree_path: dst_dir,
            branch: branch_name,
            is_spec_hub: plan.is_spec_hub,
            spec_change_slug: change_slug.clone(),
            base_branch: recorded_base_branch,
            base_origin: recorded_base_origin,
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
        if let Some(added_repo) = added.iter().find(|a| a.repo_name == r.repo_name) {
            r.base_branch = added_repo.base_branch.clone();
            r.base_origin = added_repo.base_origin.clone();
        }
    }
    if let Some(spec) = workspace.worktree_spec_mut() {
        if spec
            .primary_repo
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
            && let Some(prev_first) = prev_mounted
                .iter()
                .find(|r| !r.is_spec_hub)
                .map(|r| r.repo_name.clone())
        {
            spec.primary_repo = Some(prev_first);
        }
        let mounted_names: std::collections::HashSet<&str> =
            refreshed.iter().map(|r| r.repo_name.as_str()).collect();
        let mut seen_refs = std::collections::HashSet::new();
        spec.ref_repos.retain(|name| {
            let trimmed = name.trim();
            !trimmed.is_empty()
                && !mounted_names.contains(trimmed)
                && seen_refs.insert(trimmed.to_string())
        });
        spec.mounted_repos = refreshed;
    }

    Ok(MountSubReposReport {
        mounted: added,
        warnings,
        reused_remote_repos,
    })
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

fn is_protected_branch_name(
    origin_repo_path: &Path,
    branch_name: &str,
    protected_base: Option<&str>,
) -> bool {
    if matches!(
        branch_name,
        "main" | "master" | "develop" | "dev" | "preview" | "beta"
    ) {
        return true;
    }
    if let Some(base) = protected_base.map(str::trim).filter(|s| !s.is_empty()) {
        if base == branch_name
            || crate::normalize_branch_short_name(base, Some(origin_repo_path)) == branch_name
        {
            return true;
        }
    }
    false
}

fn cleanup_worktree_local_branch(
    origin_repo_path: &Path,
    branch: &str,
    protected_base: Option<&str>,
    force: bool,
) -> Option<Result<(), String>> {
    let name = branch.trim();
    if name.is_empty()
        || name == "HEAD"
        || is_protected_branch_name(origin_repo_path, name, protected_base)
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
    protected_base: Option<&str>,
    force: bool,
) -> Vec<(String, Result<(), String>)> {
    collect_repo_local_branches_to_cleanup(actual_branch, recorded_branch)
        .into_iter()
        .filter_map(|br| {
            cleanup_worktree_local_branch(origin_repo_path, &br, protected_base, force)
                .map(|res| (br, res))
        })
        .collect()
}

fn normalize_change_rel_dir(raw: &str) -> Option<String> {
    let unified = raw.trim().replace('\\', "/");
    let trimmed = unified.trim_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn guard_error_from_check(repo_name: String, check: DirtyCheckResult) -> RemoveGuardError {
    RemoveGuardError {
        repo_name,
        reasons: check.reasons,
        dirty_files: check.dirty_files,
        untracked_files: check.untracked_files,
        unpushed_commits: check.unpushed_commits,
        leftover_files: Vec::new(),
    }
}

fn clean_untracked_change_dir_on_disk(wt_dir: &Path, norm_change_dir: &str) -> Result<()> {
    let target_dir = wt_dir.join(norm_change_dir);
    if target_dir.exists() {
        fs::remove_dir_all(&target_dir)
            .with_context(|| format!("清理未跟踪变更目录失败: {}", target_dir.display()))?;
    }
    let mut cur = target_dir.parent();
    while let Some(dir) = cur {
        if dir == wt_dir {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        cur = dir.parent();
    }
    Ok(())
}

/// 探测子仓库当前移除就绪度（区分纯净、仅自动同步 proposal、仅生成规划文档与业务变更）
pub fn inspect_repo_remove_readiness(
    wt_dir: &Path,
    active_change_rel_dir: Option<&str>,
) -> RepoRemoveReadiness {
    let check = check_dirty_or_unpushed(wt_dir);
    let repo_name = wt_dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();

    if !check.dirty_files.is_empty() || check.unpushed_commits > 0 {
        return RepoRemoveReadiness::HasBusinessChanges(guard_error_from_check(repo_name, check));
    }
    if check.untracked_files.is_empty() {
        return RepoRemoveReadiness::Clean;
    }

    let Some(norm_dir) = active_change_rel_dir.and_then(normalize_change_rel_dir) else {
        return RepoRemoveReadiness::HasBusinessChanges(guard_error_from_check(repo_name, check));
    };
    let prefix = format!("{norm_dir}/");
    let mut all_in_change_dir = true;
    let mut only_proposal_or_meta = true;
    for file in &check.untracked_files {
        let unified = file.replace('\\', "/");
        let Some(rel) = unified.strip_prefix(&prefix) else {
            all_in_change_dir = false;
            break;
        };
        if rel != "proposal.md" && rel != ".openspec.yaml" {
            only_proposal_or_meta = false;
        }
    }

    if !all_in_change_dir {
        RepoRemoveReadiness::HasBusinessChanges(guard_error_from_check(repo_name, check))
    } else if only_proposal_or_meta {
        RepoRemoveReadiness::AutoSyncedProposalOnly
    } else {
        RepoRemoveReadiness::HasGeneratedPlanDocsOnly(check.untracked_files)
    }
}

/// 按可配置安全守卫选项从 Worktree 工作区移除指定子仓库
pub fn remove_sub_repo_with_options(
    workspace: &mut Workspace,
    repo_name: &str,
    opts: RemoveSubRepoOptions,
) -> Result<PathBuf> {
    remove_sub_repo_ex_with_options(workspace, repo_name, &opts).map(|(path, _)| path)
}

/// 从 Worktree 工作区移除指定子仓库（默认执行脏工作区安全拦截）
pub fn remove_sub_repo(workspace: &mut Workspace, repo_name: &str, force: bool) -> Result<PathBuf> {
    remove_sub_repo_with_options(
        workspace,
        repo_name,
        RemoveSubRepoOptions {
            force,
            allow_spec_hub: false,
            allow_last_business_repo: force,
            clean_untracked_change_dir: None,
        },
    )
}

fn remove_sub_repo_ex_with_options(
    workspace: &mut Workspace,
    repo_name: &str,
    opts: &RemoveSubRepoOptions,
) -> Result<(PathBuf, Vec<(String, Result<(), String>)>)> {
    let container_dir = match &workspace.kind {
        WorkspaceKind::Physical {
            path,
            worktree_spec: Some(_),
        } => path.clone(),
        _ => bail!("工作区 {} 不是 Worktree 容器", workspace.name),
    };

    let (target, business_repo_count, spec_has_spec_hub) = workspace
        .worktree_spec()
        .and_then(|s| {
            let count = s.mounted_repos.iter().filter(|r| !r.is_spec_hub).count();
            let has_spec_hub = s.mounted_repos.iter().any(|r| r.is_spec_hub);
            s.mounted_repos
                .iter()
                .find(|r| r.repo_name == repo_name)
                .cloned()
                .map(|t| (t, count, has_spec_hub))
        })
        .with_context(|| format!("Worktree {} 中未挂载子仓库: {}", workspace.name, repo_name))?;

    // 1. 需求总仓绝对红线（即使 force=true 也不可绕过）
    if target.is_spec_hub && !opts.allow_spec_hub {
        bail!("需求总仓 {} 禁止从 Worktree 中卸载", target.repo_name);
    }

    // 2. 脏工作区 / 未推送检查与受控变更目录预清理（先于末仓拦截执行）
    let mut pending_clean_dir: Option<String> = None;
    if !opts.force && target.worktree_path.exists() {
        let check = check_dirty_or_unpushed(&target.worktree_path);
        if !check.reasons.is_empty() {
            let can_clean = check.dirty_files.is_empty()
                && check.unpushed_commits == 0
                && !check.untracked_files.is_empty()
                && opts
                    .clean_untracked_change_dir
                    .as_deref()
                    .and_then(normalize_change_rel_dir)
                    .is_some_and(|norm_dir| {
                        let prefix = format!("{norm_dir}/");
                        let all_in_dir = check
                            .untracked_files
                            .iter()
                            .all(|f| f.replace('\\', "/").starts_with(&prefix));
                        if all_in_dir {
                            pending_clean_dir = Some(norm_dir);
                            true
                        } else {
                            false
                        }
                    });
            if !can_clean {
                return Err(anyhow::Error::new(guard_error_from_check(
                    target.repo_name,
                    check,
                )));
            }
        }
    }

    // 3. 最后一个业务子仓拦截（无 SpecHub 且非强删/整仓删除时，即使传 allow_last_business_repo=true 也兜底拦截）
    let effective_allow_last =
        opts.allow_last_business_repo && (opts.force || opts.allow_spec_hub || spec_has_spec_hub);
    if !target.is_spec_hub && !effective_allow_last && business_repo_count <= 1 {
        bail!(
            "工作区 {} 至少需要保留一个业务子仓库，不能移除最后一个业务仓 {}",
            workspace.name,
            target.repo_name
        );
    }

    if let Some(norm_dir) = pending_clean_dir
        && target.worktree_path.exists()
    {
        clean_untracked_change_dir_on_disk(&target.worktree_path, &norm_dir)?;
    }

    let force = opts.force;
    let actual_branch = if target.worktree_path.exists() {
        run_git_capture(&target.worktree_path, &["rev-parse", "--abbrev-ref", "HEAD"])
            .unwrap_or_else(|| target.branch.clone())
    } else {
        target.branch.clone()
    };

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
            target.base_branch.as_deref(),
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
            target.base_branch.as_deref(),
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
            if r.base_branch.is_none() {
                r.base_branch = old.base_branch.clone();
                r.base_origin = old.base_origin.clone();
            }
        }
    }
    if let Some(spec) = workspace.worktree_spec_mut() {
        if spec.primary_repo.as_deref() == Some(repo_name) {
            spec.primary_repo = refreshed
                .iter()
                .find(|r| !r.is_spec_hub)
                .map(|r| r.repo_name.clone());
        }
        spec.mounted_repos = refreshed;
    }

    Ok((target.worktree_path, branch_results))
}

/// 非强制删除 Worktree 工作区前的只读安全预检：与 `delete_worktree_workspace_with_report` 移除前的守卫一致，
/// 供调用方在实际移除磁盘目录前先确认可删（例如先确认终端停机再执行删除）。
pub fn precheck_delete_worktree_workspace(workspace: &Workspace) -> Result<()> {
    let container_dir = match &workspace.kind {
        WorkspaceKind::Physical {
            path,
            worktree_spec: Some(_),
        } => path.clone(),
        _ => return Ok(()),
    };
    let mut targets: Vec<(String, PathBuf)> = workspace
        .worktree_spec()
        .map(|spec| {
            spec.mounted_repos
                .iter()
                .map(|r| (r.repo_name.clone(), r.worktree_path.clone()))
                .collect()
        })
        .unwrap_or_default();
    if container_dir.exists() {
        for disk_repo in scan_worktree_container(&container_dir) {
            if !targets.iter().any(|(name, _)| name == &disk_repo.repo_name) {
                targets.push((disk_repo.repo_name, disk_repo.worktree_path));
            }
        }
    }
    for (repo_name, wt_path) in &targets {
        if wt_path.exists() {
            let check = check_dirty_or_unpushed(wt_path);
            if !check.reasons.is_empty() {
                return Err(anyhow::Error::new(RemoveGuardError {
                    repo_name: repo_name.clone(),
                    reasons: check.reasons,
                    dirty_files: check.dirty_files,
                    untracked_files: check.untracked_files,
                    unpushed_commits: check.unpushed_commits,
                    leftover_files: Vec::new(),
                }));
            }
        }
    }
    if container_dir.exists() {
        let managed_dirs: Vec<String> = targets
            .iter()
            .filter(|(_, p)| p.exists())
            .filter_map(|(_, p)| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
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
                if managed_dirs.iter().any(|dir| dir == &name) {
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
    Ok(())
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
    let remove_opts = RemoveSubRepoOptions {
        force,
        allow_spec_hub: true,
        allow_last_business_repo: true,
        clean_untracked_change_dir: None,
    };
    for repo_name in repo_names {
        let (_, branch_results) =
            remove_sub_repo_ex_with_options(workspace, &repo_name, &remove_opts)?;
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
        .args(["-c", "core.quotePath=false", "status", "--porcelain", "-uall"])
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

    #[test]
    fn check_dirty_or_unpushed_expands_untracked_dirs_and_non_ascii_paths() {
        let tmp = TempDirGuard::new("arbiter-wt-uall");
        let repo_dir = tmp.0.join("repo");
        init_sub_repo(&repo_dir);

        let cn_dir = repo_dir.join("中文目录");
        let spec_dir = repo_dir.join("openspec/changes/c1/specs");
        fs::create_dir_all(&cn_dir).expect("mkdir cn");
        fs::create_dir_all(&spec_dir).expect("mkdir spec");
        fs::write(cn_dir.join("文档.md"), "内容\n").expect("write cn doc");
        fs::write(spec_dir.join("a.md"), "spec\n").expect("write spec");

        let check = check_dirty_or_unpushed(&repo_dir);
        assert!(check.dirty_files.is_empty());
        assert_eq!(check.unpushed_commits, 0);
        assert!(
            check
                .untracked_files
                .contains(&"中文目录/文档.md".to_string()),
            "expected unescaped Chinese path, got {:?}",
            check.untracked_files
        );
        assert!(
            check
                .untracked_files
                .contains(&"openspec/changes/c1/specs/a.md".to_string()),
            "expected expanded untracked file, got {:?}",
            check.untracked_files
        );
    }

    #[test]
    fn inspect_repo_remove_readiness_classifies_all_levels() {
        let tmp = TempDirGuard::new("arbiter-wt-readiness");
        let repo_dir = tmp.0.join("sub-a");
        init_sub_repo(&repo_dir);

        assert!(matches!(
            inspect_repo_remove_readiness(&repo_dir, Some("openspec/changes/c1")),
            RepoRemoveReadiness::Clean
        ));

        let change_dir = repo_dir.join("openspec/changes/c1");
        fs::create_dir_all(&change_dir).expect("mkdir change");
        fs::write(change_dir.join("proposal.md"), "# P\n").expect("write proposal");
        fs::write(change_dir.join(".openspec.yaml"), "schema: spec-driven\n").expect("write yaml");

        assert!(matches!(
            inspect_repo_remove_readiness(&repo_dir, Some("/openspec\\changes/c1/")),
            RepoRemoveReadiness::AutoSyncedProposalOnly
        ));
        assert!(matches!(
            inspect_repo_remove_readiness(&repo_dir, Some("../c1")),
            RepoRemoveReadiness::HasBusinessChanges(_)
        ));
        assert!(matches!(
            inspect_repo_remove_readiness(&repo_dir, None),
            RepoRemoveReadiness::HasBusinessChanges(_)
        ));

        fs::write(change_dir.join("design.md"), "# D\n").expect("write design");
        match inspect_repo_remove_readiness(&repo_dir, Some("openspec/changes/c1")) {
            RepoRemoveReadiness::HasGeneratedPlanDocsOnly(files) => {
                assert_eq!(files.len(), 3);
            }
            other => panic!("expected HasGeneratedPlanDocsOnly, got {other:?}"),
        }

        fs::write(repo_dir.join("notes.txt"), "biz\n").expect("write biz untracked");
        match inspect_repo_remove_readiness(&repo_dir, Some("openspec/changes/c1")) {
            RepoRemoveReadiness::HasBusinessChanges(err) => {
                assert_eq!(err.repo_name, "sub-a");
                assert!(err.untracked_files.contains(&"notes.txt".to_string()));
            }
            other => panic!("expected HasBusinessChanges, got {other:?}"),
        }

        fs::remove_file(repo_dir.join("notes.txt")).expect("remove notes");
        fs::write(repo_dir.join("README.md"), "dirty\n").expect("dirty README");
        assert!(matches!(
            inspect_repo_remove_readiness(&repo_dir, Some("openspec/changes/c1")),
            RepoRemoveReadiness::HasBusinessChanges(_)
        ));
    }

    #[test]
    fn remove_sub_repo_with_options_enforces_guards_and_preclean_and_primary_repo() {
        let tmp = TempDirGuard::new("arbiter-wt-opts");
        let root_dir = tmp.0.join("root");
        init_sub_repo(&root_dir.join("spec-hub"));
        init_sub_repo(&root_dir.join("z-service"));
        init_sub_repo(&root_dir.join("a-common"));
        init_sub_repo(&root_dir.join("b-helper"));

        let (mut project, _) = discover_project(&root_dir).expect("discover project");
        project.spec_hub = Some(crate::model::SpecHubConfig {
            path: root_dir.join("spec-hub"),
            repo_name: Some("spec-hub".to_string()),
            mode: crate::model::SpecHubMode::BranchPr,
        });

        let plans = vec![
            RepoMountPlan {
                repo_query: "spec-hub".to_string(),
                base_override: None,
                branch_override: None,
                is_spec_hub: true,
                origin_override: None,
            },
            RepoMountPlan {
                repo_query: "z-service".to_string(),
                base_override: None,
                branch_override: None,
                is_spec_hub: false,
                origin_override: None,
            },
        ];
        let mut ws = create_spec_worktree_workspace(
            &project,
            "wt-opts",
            Some("my-change"),
            None,
            None,
            &plans,
        )
        .expect("create spec worktree");

        // 1. SpecHub 绝对红线（即使 force=true 也不可绕过）
        let hub_err = remove_sub_repo_with_options(
            &mut ws,
            "spec-hub",
            RemoveSubRepoOptions {
                force: true,
                allow_spec_hub: false,
                allow_last_business_repo: true,
                clean_untracked_change_dir: None,
            },
        )
        .expect_err("SpecHub must be blocked even with force=true");
        assert!(hub_err.to_string().contains("需求总仓"));

        // 2. 脏工作区优先于末仓拦截（z-service 为当前唯一业务仓）
        let wt_z = root_dir.join(".worktrees/wt-opts/z-service");
        fs::write(wt_z.join("README.md"), "dirty\n").expect("dirty z-service");
        let dirty_err = remove_sub_repo_with_options(
            &mut ws,
            "z-service",
            RemoveSubRepoOptions {
                force: false,
                allow_spec_hub: false,
                allow_last_business_repo: false,
                clean_untracked_change_dir: None,
            },
        )
        .expect_err("dirty must fail before last-repo guard");
        assert!(
            dirty_err.downcast_ref::<RemoveGuardError>().is_some(),
            "expected RemoveGuardError before last-repo guard, got: {dirty_err}"
        );
        run_git(&wt_z, &["checkout", "--", "README.md"]);

        // 2b + 3. 仅有可清理变更目录但为最后一个业务仓时，应在第 3 步被拦截且保留文件不误删
        let z_change = wt_z.join("openspec/changes/my-change");
        fs::create_dir_all(&z_change).expect("mkdir z_change");
        fs::write(z_change.join("proposal.md"), "# P\n").expect("write proposal");
        let last_err = remove_sub_repo_with_options(
            &mut ws,
            "z-service",
            RemoveSubRepoOptions {
                force: false,
                allow_spec_hub: false,
                allow_last_business_repo: false,
                clean_untracked_change_dir: Some("openspec/changes/my-change".to_string()),
            },
        )
        .expect_err("last business repo must be blocked");
        assert!(last_err.to_string().contains("最后一个业务仓"));
        assert!(z_change.join("proposal.md").exists());

        // 清理 z_change 后测试 add_sub_repos_ex 主仓锁定与 ref_repos 去重
        fs::remove_dir_all(wt_z.join("openspec")).expect("clean z openspec");
        if let Some(spec) = ws.worktree_spec_mut() {
            spec.ref_repos = vec![
                "a-common".to_string(),
                "b-helper".to_string(),
                "a-common".to_string(),
            ];
            assert!(spec.primary_repo.is_none());
        }
        add_sub_repos(&project, &mut ws, &["a-common".to_string()], None)
            .expect("mount a-common");
        {
            let spec = ws.worktree_spec().unwrap();
            assert_eq!(
                spec.primary_repo.as_deref(),
                Some("z-service"),
                "adding alphabetically earlier repo must lock previous primary repo"
            );
            assert_eq!(spec.resolved_primary_repo().as_deref(), Some("z-service"));
            assert_eq!(spec.ref_repos, vec!["b-helper".to_string()]);
        }

        // a-common 存在路径穿越预清理时应被 RemoveGuardError 拦截
        let wt_a = root_dir.join(".worktrees/wt-opts/a-common");
        let a_change = wt_a.join("openspec/changes/my-change");
        fs::create_dir_all(&a_change).expect("mkdir a_change");
        fs::write(a_change.join("proposal.md"), "# P\n").expect("write a proposal");
        fs::write(a_change.join(".openspec.yaml"), "schema: s\n").expect("write a yaml");

        let trav_err = remove_sub_repo_with_options(
            &mut ws,
            "a-common",
            RemoveSubRepoOptions {
                force: false,
                allow_spec_hub: false,
                allow_last_business_repo: false,
                clean_untracked_change_dir: Some("../my-change".to_string()),
            },
        )
        .expect_err("path traversal clean_untracked_change_dir must be rejected");
        assert!(trav_err.downcast_ref::<RemoveGuardError>().is_some());

        // 合法 clean_untracked_change_dir 预清理并移除 a-common（同时清理空父目录）
        remove_sub_repo_with_options(
            &mut ws,
            "a-common",
            RemoveSubRepoOptions {
                force: false,
                allow_spec_hub: false,
                allow_last_business_repo: false,
                clean_untracked_change_dir: Some("/openspec/changes/my-change/".to_string()),
            },
        )
        .expect("preclean should allow removing a-common");
        assert!(!wt_a.exists());

        // 重新挂载 a-common 并移除原主仓 z-service，验证 primary_repo 自动切换到 a-common
        add_sub_repos(&project, &mut ws, &["a-common".to_string()], None)
            .expect("remount a-common");
        remove_sub_repo_with_options(
            &mut ws,
            "z-service",
            RemoveSubRepoOptions {
                force: false,
                allow_spec_hub: false,
                allow_last_business_repo: false,
                clean_untracked_change_dir: None,
            },
        )
        .expect("remove primary z-service");
        assert_eq!(
            ws.worktree_spec().unwrap().primary_repo.as_deref(),
            Some("a-common")
        );

        // 允许卸载最后一个业务仓时，primary_repo 应清空为 None
        remove_sub_repo_with_options(
            &mut ws,
            "a-common",
            RemoveSubRepoOptions {
                force: false,
                allow_spec_hub: false,
                allow_last_business_repo: true,
                clean_untracked_change_dir: None,
            },
        )
        .expect("remove last business repo when allowed");
        assert_eq!(ws.worktree_spec().unwrap().primary_repo, None);

        // 整工作区删除（allow_spec_hub=true）应能安全卸载 spec-hub 并清理容器
        delete_worktree_workspace(&mut ws, false).expect("delete workspace with spec-hub");
        assert!(!root_dir.join(".worktrees/wt-opts").exists());
    }
}
