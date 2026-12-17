use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use similar::{ChangeTag, TextDiff};

use arbiter_workspace::{BaseRefOrigin, normalize_branch_short_name};

use crate::provider::{
    collect_search_paths, extract_clean_version, is_remote_version_newer, resolve_executable_in_env,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenSpecArtifactStatus {
    Done,
    Ready,
    Blocked,
}

impl OpenSpecArtifactStatus {
    pub fn label(self) -> &'static str {
        match self {
            OpenSpecArtifactStatus::Done => "已完成",
            OpenSpecArtifactStatus::Ready => "待生成",
            OpenSpecArtifactStatus::Blocked => "等待前置",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenSpecArtifactFileMeta {
    pub path: PathBuf,
    pub repo_name: Option<String>,
    pub rel_path: String,
}

#[derive(Debug, Clone)]
pub struct OpenSpecArtifactItem {
    pub id: String,
    pub label: String,
    pub output_path: String,
    pub resolved_path: Option<PathBuf>,
    pub all_files: Vec<PathBuf>,
    pub file_metas: Vec<OpenSpecArtifactFileMeta>,
    pub preview_text: Option<String>,
    pub status: OpenSpecArtifactStatus,
    pub exists: bool,
    pub requires: Vec<String>,
    pub skipped: bool,
}

#[derive(Debug, Clone)]
pub struct OpenSpecTaskItem {
    pub task_key: String,
    pub group: String,
    pub text: String,
    pub done: bool,
    pub line_idx: usize,
    pub source_repo: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OpenSpecStoreEntry {
    pub id: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct OpenSpecChangeSummary {
    pub name: String,
    pub title: Option<String>,
    pub spec_root: PathBuf,
    pub schema_name: String,
    pub skip_specs: bool,
    pub done_tasks: usize,
    pub total_tasks: usize,
    pub planning_complete: bool,
    pub updated_at: u64,
}

#[derive(Debug, Clone, Default)]
pub struct OpenSpecWorkspaceSnapshot {
    pub spec_root: Option<PathBuf>,
    pub available_roots: Vec<PathBuf>,
    pub cli_available: bool,
    pub changes: Vec<String>,
    pub branch_changes: Vec<PendingHubChange>,
    pub selected_change: Option<String>,
    pub schema_name: String,
    pub skip_specs: bool,
    pub is_planning_complete: bool,
    pub artifacts: Vec<OpenSpecArtifactItem>,
    pub tasks_path: Option<PathBuf>,
    pub tasks: Vec<OpenSpecTaskItem>,
    pub done_tasks: usize,
    pub total_tasks: usize,
}

/// 并行执行任务描述（用于生成纯主 Agent 内置 Subagent 一键并行编排上下文）
#[derive(Debug, Clone)]
pub struct ParallelApplyTask {
    pub key: String,
    pub group: String,
    pub title: String,
    pub repo_name: Option<String>,
    pub depends_on: Vec<String>,
    pub ready: bool,
}

/// Worktree 未挂载候选业务仓/参考仓信息（用于规划前静态预检与规划指令候选仓透传）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateRepoInfo {
    pub name: String,
    pub rel_path: PathBuf,
    pub abs_path: PathBuf,
    pub is_ref_repo: bool,
}

/// 规划前本地静态预检结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanRepoPrecheckResult {
    pub zero_business_repos: bool,
    pub mentioned_unmounted_repos: Vec<CandidateRepoInfo>,
}

/// 规划阶段仓库范围与自动补充策略透传上下文
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoScopeDispatchContext {
    pub candidate_repos: Vec<CandidateRepoInfo>,
    pub auto_mount_missing_repos: bool,
}

fn has_openspec_dir(dir: &Path) -> bool {
    let os_dir = dir.join("openspec");
    os_dir.is_dir()
        && (os_dir.join("changes").is_dir()
            || os_dir.join("config.yaml").is_file()
            || os_dir.join("specs").is_dir())
}

/// 检查目录是否包含有效的 `openspec/` 规范结构
pub fn dir_has_openspec(dir: &Path) -> bool {
    has_openspec_dir(dir)
}

fn same_dir_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn is_spec_hub_mount_path(candidate: &Path, hub: &Path, is_worktree: bool) -> bool {
    if same_dir_path(candidate, hub) {
        return true;
    }
    if !is_worktree {
        return false;
    }
    let dot_git = candidate.join(".git");
    if dot_git.is_file() {
        let Ok(content) = fs::read_to_string(&dot_git) else {
            return false;
        };
        let Some(raw_gitdir) = content.lines().find_map(|line| {
            line.trim()
                .strip_prefix("gitdir:")
                .map(str::trim)
                .filter(|s| !s.is_empty())
        }) else {
            return false;
        };
        let raw_path = Path::new(raw_gitdir);
        let gitdir = if raw_path.is_absolute() {
            raw_path.to_path_buf()
        } else {
            candidate.join(raw_path)
        };
        let Ok(canon_gitdir) = fs::canonicalize(&gitdir) else {
            return false;
        };
        let hub_dot_git = hub.join(".git");
        if hub_dot_git.is_dir() {
            return fs::canonicalize(&hub_dot_git)
                .is_ok_and(|canon_hub_git| canon_gitdir.starts_with(&canon_hub_git));
        }
        if !hub_dot_git.exists() {
            return fs::canonicalize(hub).is_ok_and(|canon_hub| {
                canon_gitdir == canon_hub
                    || canon_gitdir.starts_with(canon_hub.join("worktrees"))
                    || (hub.join("HEAD").is_file() && canon_gitdir.starts_with(&canon_hub))
            });
        }
        return false;
    }
    if !dot_git.exists() {
        return hub.file_name().is_some()
            && candidate.file_name() == hub.file_name()
            && has_openspec_dir(candidate);
    }
    false
}

/// 判断 `spec_root` 是否为独立于全部有效业务仓的外部 SpecHub（而非某个业务子仓自身）
fn is_external_spec_root(spec_root: &Path, business_repos: &[(String, PathBuf)]) -> bool {
    !business_repos.is_empty()
        && !business_repos
            .iter()
            .any(|(_, repo_path)| same_dir_path(repo_path, spec_root))
}

/// 多有效业务仓共享全局方案的唯一目标路径：外部 SpecHub 变更目录，或退化场景下的主业务仓变更目录
/// （优先传入的 `primary_repo` 对应仓，缺失时才回退首个业务仓）
fn multi_repo_overall_design_target(
    spec_root: &Path,
    business_repos: &[(String, PathBuf)],
    primary_repo: Option<&str>,
    change: &str,
    change_id: Option<&str>,
) -> PathBuf {
    if is_external_spec_root(spec_root, business_repos) {
        return spec_root
            .join("openspec")
            .join("changes")
            .join(change)
            .join("overall-design.md");
    }
    primary_repo
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .and_then(|name| business_repos.iter().find(|(n, _)| n == name))
        .or_else(|| business_repos.first())
        .map(|(_, repo_path)| {
            resolve_subrepo_change_dir(repo_path, change, change_id).join("overall-design.md")
        })
        .unwrap_or_else(|| {
            spec_root
                .join("openspec")
                .join("changes")
                .join(change)
                .join("overall-design.md")
        })
}

/// 外部 SpecHub 在允许写入共享 overall-design.md 时必须持续遵守的 proposal.md 只读红线
fn external_spec_hub_proposal_readonly_clause(
    spec_root: &Path,
    business_repos: &[(String, PathBuf)],
    change: &str,
) -> Option<String> {
    if !is_external_spec_root(spec_root, business_repos) {
        return None;
    }
    let proposal_path = spec_root
        .join("openspec")
        .join("changes")
        .join(change)
        .join("proposal.md");
    Some(format!(
        "- **外部 SpecHub `proposal.md` 严格只读锁定**：`{}` 为定稿输入，**严禁修改、重写或覆盖外部 SpecHub `proposal.md`**（多有效业务仓设计阶段仅允许写入共享 `overall-design.md`）。",
        proposal_path.display()
    ))
}

/// 在业务子仓内查找已存在的变更目录（兼容 `<slug>-<change_id>` 与 `<slug>` 命名）
pub fn find_subrepo_change_dir(
    repo_path: &Path,
    change_slug: &str,
    change_id: Option<&str>,
) -> Option<PathBuf> {
    find_subrepo_change_dir_inner(repo_path, change_slug, change_id, false).ok().flatten()
}

/// Verdicts cannot use the board's first-match fallback for an ambiguous change directory.
pub fn find_review_subrepo_change_dir(
    repo_path: &Path,
    change_slug: &str,
    change_id: Option<&str>,
) -> Result<Option<PathBuf>> {
    find_subrepo_change_dir_inner(repo_path, change_slug, change_id, true)
}

fn find_subrepo_change_dir_inner(
    repo_path: &Path,
    change_slug: &str,
    change_id: Option<&str>,
    unique_fallback: bool,
) -> Result<Option<PathBuf>> {
    let slug = change_slug.trim();
    if slug.is_empty() {
        return Ok(None);
    }
    let changes_dir = repo_path.join("openspec").join("changes");
    if let Some(cid) = change_id.map(str::trim).filter(|s| !s.is_empty())
        && !slug.ends_with(&format!("-{cid}"))
    {
        let with_id = changes_dir.join(format!("{slug}-{cid}"));
        if with_id.is_dir() {
            return Ok(Some(with_id));
        }
    }
    let exact = changes_dir.join(slug);
    if exact.is_dir() {
        return Ok(Some(exact));
    }
    let prefix = format!("{slug}-");
    let entries = match fs::read_dir(&changes_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("读取变更目录失败: {}", changes_dir.display())),
    };
    let mut matched: Option<PathBuf> = None;
    for entry in entries {
        let e = match entry {
            Ok(e) => e,
            Err(e) if unique_fallback => return Err(e.into()),
            Err(_) => continue,
        };
        let p = e.path();
        if !p.is_dir() {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        if name == "archive" || name.starts_with('.') {
            continue;
        }
        if name.starts_with(&prefix) {
            if unique_fallback && matched.is_some() {
                bail!("变更 {slug} 的子仓目录有歧义: {}", changes_dir.display());
            }
            matched = Some(p);
            if !unique_fallback {
                break;
            }
        }
    }
    Ok(matched)
}

/// 解析业务子仓内用于落盘/查找的变更目录路径（优先命中已存在目录，否则按规范拼接）
pub fn resolve_subrepo_change_dir(
    repo_path: &Path,
    change_slug: &str,
    change_id: Option<&str>,
) -> PathBuf {
    if let Some(existing) = find_subrepo_change_dir(repo_path, change_slug, change_id) {
        return existing;
    }
    let slug = change_slug.trim();
    let changes_dir = repo_path.join("openspec").join("changes");
    if let Some(cid) = change_id.map(str::trim).filter(|s| !s.is_empty())
        && !slug.ends_with(&format!("-{cid}"))
    {
        changes_dir.join(format!("{slug}-{cid}"))
    } else {
        changes_dir.join(slug)
    }
}

/// 在当前工作区目录、挂载子仓与显式 SpecHub 中探测 OpenSpec 根目录（不按仓库名硬编码猜测）
pub fn discover_openspec_roots_ex(
    ws_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
    spec_hub: Option<&Path>,
    is_worktree: bool,
) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !p.as_os_str().is_empty() && has_openspec_dir(&p) && !candidates.contains(&p) {
            candidates.push(p);
        }
    };

    if let Some(hub_path) = spec_hub {
        // 若 Worktree 内已挂载该 SpecHub 的副本，优先指向 Worktree 副本避免写脏主干
        for m in mounted_repos {
            if is_spec_hub_mount_path(m, hub_path, is_worktree) {
                push_unique(m.clone());
            }
        }
        push_unique(hub_path.to_path_buf());
    }

    push_unique(ws_cwd.to_path_buf());
    for m in mounted_repos {
        push_unique(m.clone());
    }

    // 仅非 Worktree 工作区允许回退扫描根项目与主干一级子目录，严禁 Worktree 越界串扫主干子仓
    if !is_worktree {
        push_unique(root_dir.to_path_buf());
        if let Ok(entries) = fs::read_dir(root_dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    push_unique(p);
                }
            }
        }
    }
    candidates
}

/// 在当前工作区目录、挂载子仓与根项目中探测 OpenSpec 根目录（兼容旧签名）
pub fn discover_openspec_roots(
    ws_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
) -> Vec<PathBuf> {
    discover_openspec_roots_ex(ws_cwd, mounted_repos, root_dir, None, false)
}

fn run_openspec_cmd(cwd: &Path, args: &[&str]) -> Result<std::process::Output> {
    let bin = resolve_executable_in_env("openspec")
        .context("未检测到 openspec 命令（请先安装或刷新环境探测）")?;
    let mut cmd = Command::new(bin);
    cmd.current_dir(cwd).args(args);
    if let Ok(joined) = std::env::join_paths(collect_search_paths()) {
        cmd.env("PATH", joined);
    }
    cmd.output().context("执行 openspec 命令失败")
}

/// 加载当前工作区的 OpenSpec 规范与变更快照（支持显式 SpecHub 与 Worktree 隔离）
#[allow(clippy::too_many_arguments)]
pub fn load_openspec_workspace_ex(
    ws_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
    spec_hub: Option<&Path>,
    is_worktree: bool,
    preferred_root: Option<&Path>,
    preferred_change: Option<&str>,
    ws_name: &str,
) -> OpenSpecWorkspaceSnapshot {
    load_openspec_workspace_with_primary(
        ws_cwd,
        mounted_repos,
        root_dir,
        spec_hub,
        None,
        is_worktree,
        preferred_root,
        preferred_change,
        ws_name,
    )
}

/// 加载当前工作区的 OpenSpec 规范与变更快照（含选定主仓路径以精准定位全局方案 overall-design.md）
#[allow(clippy::too_many_arguments)]
pub fn load_openspec_workspace_with_primary(
    ws_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
    spec_hub: Option<&Path>,
    primary_repo_path: Option<&Path>,
    is_worktree: bool,
    preferred_root: Option<&Path>,
    preferred_change: Option<&str>,
    ws_name: &str,
) -> OpenSpecWorkspaceSnapshot {
    load_openspec_workspace_with_change_id(
        ws_cwd,
        mounted_repos,
        root_dir,
        spec_hub,
        primary_repo_path,
        is_worktree,
        preferred_root,
        preferred_change,
        ws_name,
        None,
    )
}

/// 加载当前工作区的 OpenSpec 规范与变更快照（支持显式传入 `change_id` 精确匹配子仓变更目录）
#[allow(clippy::too_many_arguments)]
pub fn load_openspec_workspace_with_change_id(
    ws_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
    spec_hub: Option<&Path>,
    primary_repo_path: Option<&Path>,
    is_worktree: bool,
    preferred_root: Option<&Path>,
    preferred_change: Option<&str>,
    ws_name: &str,
    change_id: Option<&str>,
) -> OpenSpecWorkspaceSnapshot {
    let available_roots =
        discover_openspec_roots_ex(ws_cwd, mounted_repos, root_dir, spec_hub, is_worktree);
    let cli_available = resolve_executable_in_env("openspec").is_some();

    let spec_root = preferred_root
        .filter(|p| available_roots.iter().any(|r| r == *p))
        .map(Path::to_path_buf)
        .or_else(|| available_roots.first().cloned());

    let Some(root) = spec_root.clone() else {
        return OpenSpecWorkspaceSnapshot {
            available_roots,
            cli_available,
            ..Default::default()
        };
    };

    let all_biz_repos: Vec<PathBuf> = mounted_repos
        .iter()
        .filter(|m| spec_hub.is_none_or(|hub| !is_spec_hub_mount_path(m, hub, is_worktree)))
        .cloned()
        .collect();
    let scan_biz_repos: Vec<PathBuf> = all_biz_repos
        .iter()
        .filter(|m| !same_dir_path(m, &root))
        .cloned()
        .collect();
    let is_multi_repo = all_biz_repos.len() >= 2;

    load_openspec_snapshot_for_root(
        root,
        available_roots,
        cli_available,
        preferred_change,
        ws_name,
        &all_biz_repos,
        &scan_biz_repos,
        primary_repo_path,
        is_multi_repo,
        change_id,
    )
}

/// 加载当前工作区的 OpenSpec 规范与变更快照（兼容旧签名）
pub fn load_openspec_workspace(
    ws_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
    preferred_root: Option<&Path>,
    preferred_change: Option<&str>,
    ws_name: &str,
) -> OpenSpecWorkspaceSnapshot {
    load_openspec_workspace_ex(
        ws_cwd,
        mounted_repos,
        root_dir,
        None,
        false,
        preferred_root,
        preferred_change,
        ws_name,
    )
}

#[allow(clippy::too_many_arguments)]
fn load_openspec_snapshot_for_root(
    root: PathBuf,
    available_roots: Vec<PathBuf>,
    cli_available: bool,
    preferred_change: Option<&str>,
    ws_name: &str,
    all_biz_repos: &[PathBuf],
    business_repos: &[PathBuf],
    primary_repo_path: Option<&Path>,
    is_multi_repo: bool,
    change_id: Option<&str>,
) -> OpenSpecWorkspaceSnapshot {

    let changes = scan_active_changes(&root);
    let ws_slug = ws_name.trim().to_ascii_lowercase();
    let selected_change = preferred_change
        .filter(|c| changes.iter().any(|x| x == *c))
        .map(str::to_string)
        .or_else(|| {
            if ws_slug.is_empty() {
                None
            } else {
                changes
                    .iter()
                    .find(|c| c.eq_ignore_ascii_case(&ws_slug))
                    .cloned()
            }
        });

    let mut snap = OpenSpecWorkspaceSnapshot {
        spec_root: Some(root.clone()),
        available_roots,
        cli_available,
        changes,
        branch_changes: Vec::new(),
        selected_change: selected_change.clone(),
        schema_name: "spec-driven".to_string(),
        skip_specs: false,
        is_planning_complete: false,
        artifacts: Vec::new(),
        tasks_path: None,
        tasks: Vec::new(),
        done_tasks: 0,
        total_tasks: 0,
    };

    let Some(change_name) = selected_change else {
        return snap;
    };

    let change_dir_meta = root.join("openspec").join("changes").join(&change_name);
    let mut skip_specs = has_skip_specs_flag(&change_dir_meta);
    snap.skip_specs = skip_specs;

    let mut loaded_from_cli = false;
    if cli_available
        && let Ok(out) = run_openspec_cmd(&root, &["status", "--change", &change_name, "--json"])
        && out.status.success()
        && let Ok(val) = serde_json::from_slice::<Value>(&out.stdout)
    {
        if let Some(schema) = val.get("schemaName").and_then(|v| v.as_str()) {
            snap.schema_name = schema.to_string();
        }
        snap.is_planning_complete = val
            .get("isPlanningComplete")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let paths_map = val.get("artifactPaths").and_then(|v| v.as_object());

        if let Some(arr) = val.get("artifacts").and_then(|v| v.as_array()) {
            for item in arr {
                let id = item
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if id.is_empty() {
                    continue;
                }
                let out_path = item
                    .get("outputPath")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let raw_status = item.get("status").and_then(|v| v.as_str()).unwrap_or("");
                let skipped = raw_status == "skipped"
                    || item
                        .get("skipped")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                    || (skip_specs && id == "specs");
                if skipped && id == "specs" {
                    skip_specs = true;
                }
                let status = if skipped {
                    OpenSpecArtifactStatus::Done
                } else {
                    match raw_status {
                        "done" => OpenSpecArtifactStatus::Done,
                        "ready" => OpenSpecArtifactStatus::Ready,
                        _ => OpenSpecArtifactStatus::Blocked,
                    }
                };
                let requires = item
                    .get("requires")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(str::to_string))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_else(|| default_artifact_requires(&id));
                let resolved_path = paths_map
                    .and_then(|m| m.get(&id))
                    .and_then(|entry| {
                        entry
                            .get("existingOutputPaths")
                            .and_then(|a| a.as_array())
                            .and_then(|a| a.first())
                            .and_then(|v| v.as_str())
                            .or_else(|| entry.get("resolvedOutputPath").and_then(|v| v.as_str()))
                    })
                    .filter(|s| !s.contains('*'))
                    .map(PathBuf::from)
                    .or_else(|| fallback_artifact_path(&root, &change_name, &id));
                let all_files =
                    collect_artifact_files(&root, &change_name, &id, resolved_path.as_ref());
                let exists =
                    !all_files.is_empty() || resolved_path.as_ref().is_some_and(|p| p.is_file());
                let first_existing = all_files
                    .first()
                    .cloned()
                    .or_else(|| resolved_path.as_ref().filter(|p| p.is_file()).cloned());
                let preview_text = first_existing.as_deref().and_then(read_preview_excerpt);
                snap.artifacts.push(OpenSpecArtifactItem {
                    label: artifact_zh_label(&id).to_string(),
                    id,
                    output_path: out_path,
                    resolved_path: first_existing.or(resolved_path),
                    all_files,
                    file_metas: Vec::new(),
                    preview_text,
                    status,
                    exists,
                    requires,
                    skipped,
                });
            }
            snap.skip_specs = skip_specs;
            loaded_from_cli = !snap.artifacts.is_empty();
        }
    }

    if !loaded_from_cli {
        let change_dir = root.join("openspec").join("changes").join(&change_name);
        let prop_path = change_dir.join("proposal.md");
        let has_prop = prop_path.is_file();
        let specs_files = collect_all_markdown_in(&change_dir.join("specs"));
        let specs_file = specs_files.first().cloned();
        let has_specs = !specs_files.is_empty();
        let design_path = change_dir.join("design.md");
        let has_design = design_path.is_file();
        let tasks_path = change_dir.join("tasks.md");
        let has_tasks = tasks_path.is_file();
        snap.skip_specs = skip_specs;
        snap.is_planning_complete = if skip_specs {
            has_prop && has_tasks
        } else {
            has_prop && has_specs && has_design && has_tasks
        };

        snap.artifacts = vec![
            OpenSpecArtifactItem {
                id: "proposal".to_string(),
                label: artifact_zh_label("proposal").to_string(),
                output_path: "proposal.md".to_string(),
                resolved_path: Some(prop_path.clone()),
                all_files: if has_prop {
                    vec![prop_path.clone()]
                } else {
                    Vec::new()
                },
                file_metas: Vec::new(),
                preview_text: has_prop.then(|| read_preview_excerpt(&prop_path)).flatten(),
                status: if has_prop {
                    OpenSpecArtifactStatus::Done
                } else {
                    OpenSpecArtifactStatus::Ready
                },
                exists: has_prop,
                requires: Vec::new(),
                skipped: false,
            },
            OpenSpecArtifactItem {
                id: "specs".to_string(),
                label: artifact_zh_label("specs").to_string(),
                output_path: "specs/**/*.md".to_string(),
                resolved_path: specs_file.clone(),
                all_files: specs_files,
                file_metas: Vec::new(),
                preview_text: specs_file.as_deref().and_then(read_preview_excerpt),
                status: if skip_specs || has_specs {
                    OpenSpecArtifactStatus::Done
                } else if has_prop {
                    OpenSpecArtifactStatus::Ready
                } else {
                    OpenSpecArtifactStatus::Blocked
                },
                exists: has_specs,
                requires: vec!["proposal".to_string()],
                skipped: skip_specs,
            },
            OpenSpecArtifactItem {
                id: "design".to_string(),
                label: artifact_zh_label("design").to_string(),
                output_path: "design.md".to_string(),
                resolved_path: Some(design_path.clone()),
                all_files: if has_design {
                    vec![design_path.clone()]
                } else {
                    Vec::new()
                },
                file_metas: Vec::new(),
                preview_text: has_design
                    .then(|| read_preview_excerpt(&design_path))
                    .flatten(),
                status: if has_design {
                    OpenSpecArtifactStatus::Done
                } else if has_prop {
                    OpenSpecArtifactStatus::Ready
                } else {
                    OpenSpecArtifactStatus::Blocked
                },
                exists: has_design,
                requires: vec!["proposal".to_string()],
                skipped: false,
            },
            OpenSpecArtifactItem {
                id: "tasks".to_string(),
                label: artifact_zh_label("tasks").to_string(),
                output_path: "tasks.md".to_string(),
                resolved_path: Some(tasks_path.clone()),
                all_files: if has_tasks {
                    vec![tasks_path.clone()]
                } else {
                    Vec::new()
                },
                file_metas: Vec::new(),
                preview_text: has_tasks
                    .then(|| read_preview_excerpt(&tasks_path))
                    .flatten(),
                status: if has_tasks {
                    OpenSpecArtifactStatus::Done
                } else if (has_specs && has_design) || (skip_specs && has_prop) {
                    OpenSpecArtifactStatus::Ready
                } else {
                    OpenSpecArtifactStatus::Blocked
                },
                exists: has_tasks,
                requires: if skip_specs {
                    vec!["proposal".to_string()]
                } else {
                    vec!["specs".to_string(), "design".to_string()]
                },
                skipped: false,
            },
        ];
    }

    let change_root_dir = root.join("openspec").join("changes").join(&change_name);
    let tasks_file = change_root_dir.join("tasks.md");
    let has_proposal = snap
        .artifacts
        .iter()
        .find(|a| a.id == "proposal")
        .is_some_and(|a| a.status == OpenSpecArtifactStatus::Done);

    // 多仓 Worktree 模式下聚合业务子仓的 design / specs / tasks（业务子仓文件优先于总仓）
    if !business_repos.is_empty() {
        let mut sub_design_files: Vec<PathBuf> = Vec::new();
        let mut sub_specs_files: Vec<PathBuf> = Vec::new();
        let mut sub_tasks_files: Vec<(String, PathBuf)> = Vec::new();
        for repo in business_repos {
            let Some(sub_dir) = find_subrepo_change_dir(repo, &change_name, change_id) else {
                continue;
            };
            let dp = sub_dir.join("design.md");
            if dp.is_file() {
                sub_design_files.push(dp);
            }
            sub_specs_files.extend(collect_all_markdown_in(&sub_dir.join("specs")));
            let tp = sub_dir.join("tasks.md");
            if tp.is_file() {
                let repo_name = repo
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("subrepo")
                    .to_string();
                sub_tasks_files.push((repo_name, tp));
            }
        }

        let merge_sub_files = |art: &mut OpenSpecArtifactItem, sub_files: Vec<PathBuf>| {
            if sub_files.is_empty() {
                return;
            }
            let mut merged = Vec::new();
            for p in sub_files {
                if !merged.contains(&p) {
                    merged.push(p);
                }
            }
            for p in std::mem::take(&mut art.all_files) {
                if !merged.contains(&p) {
                    merged.push(p);
                }
            }
            art.resolved_path = merged.first().cloned();
            art.preview_text = art
                .resolved_path
                .as_deref()
                .and_then(read_preview_excerpt);
            art.all_files = merged;
            art.exists = true;
            art.status = OpenSpecArtifactStatus::Done;
        };

        let sub_task_paths: Vec<PathBuf> = sub_tasks_files.iter().map(|(_, p)| p.clone()).collect();
        for art in &mut snap.artifacts {
            match art.id.as_str() {
                "design" => merge_sub_files(art, sub_design_files.clone()),
                "specs" => merge_sub_files(art, sub_specs_files.clone()),
                "tasks" => merge_sub_files(art, sub_task_paths.clone()),
                _ => {}
            }
        }

        if is_multi_repo {
            let ordered_repos: Vec<&PathBuf> = {
                let mut v = Vec::new();
                if let Some(pp) = primary_repo_path
                    && let Some(matched) = all_biz_repos.iter().find(|r| same_dir_path(r, pp))
                {
                    v.push(matched);
                }
                for r in all_biz_repos {
                    if !v.iter().any(|x| same_dir_path(x, r)) {
                        v.push(r);
                    }
                }
                v
            };
            let root_is_biz_repo = all_biz_repos.iter().any(|r| same_dir_path(r, &root));
            let external_hub = !root_is_biz_repo;
            let hub_overall_path = change_root_dir.join("overall-design.md");
            let mut overall_files: Vec<PathBuf> = Vec::new();
            let default_overall_path = if external_hub {
                hub_overall_path.clone()
            } else {
                ordered_repos
                    .first()
                    .map(|r| resolve_subrepo_change_dir(r, &change_name, change_id).join("overall-design.md"))
                    .unwrap_or_else(|| hub_overall_path.clone())
            };
            if external_hub && hub_overall_path.is_file() {
                // 双份并存唯一权威口径：外部 SpecHub 存在全局方案时仅读取该版本
                overall_files.push(hub_overall_path.clone());
            } else if let Some(primary_repo) = ordered_repos.first() {
                // 旧主仓副本仅在 SpecHub 缺失时作为只读兜底；只读有效主仓，不采纳其他子仓残留
                if let Some(sub_dir) = find_subrepo_change_dir(
                    primary_repo,
                    &change_name,
                    change_id,
                ) {
                    let op = sub_dir.join("overall-design.md");
                    if op.is_file() {
                        overall_files.push(op);
                    }
                }
            }
            if overall_files.is_empty() && !external_hub && hub_overall_path.is_file() {
                overall_files.push(hub_overall_path.clone());
            }
            let has_overall = !overall_files.is_empty();
            let resolved_overall = overall_files.first().cloned().or(Some(default_overall_path));
            let overall_art = OpenSpecArtifactItem {
                id: "overall-design".to_string(),
                label: artifact_zh_label("overall-design").to_string(),
                output_path: "overall-design.md".to_string(),
                preview_text: overall_files
                    .first()
                    .and_then(|p| read_preview_excerpt(p)),
                resolved_path: resolved_overall,
                all_files: overall_files,
                file_metas: Vec::new(),
                status: if has_overall {
                    OpenSpecArtifactStatus::Done
                } else if has_proposal {
                    OpenSpecArtifactStatus::Ready
                } else {
                    OpenSpecArtifactStatus::Blocked
                },
                exists: has_overall,
                requires: vec!["proposal".to_string()],
                skipped: false,
            };
            let insert_idx = snap
                .artifacts
                .iter()
                .position(|a| a.id == "proposal")
                .map(|i| i + 1)
                .unwrap_or(0);
            snap.artifacts.insert(insert_idx, overall_art);
        }

        let mut test_plan_files: Vec<PathBuf> = Vec::new();
        for repo in all_biz_repos {
            let Some(sub_dir) = find_subrepo_change_dir(repo, &change_name, change_id) else {
                continue;
            };
            for cand in ["test-plan.md", "self-test.md"] {
                let tp = sub_dir.join(cand);
                if tp.is_file() && !test_plan_files.contains(&tp) {
                    test_plan_files.push(tp);
                }
            }
        }
        for cand in ["test-plan.md", "self-test.md"] {
            let tp = change_root_dir.join(cand);
            if tp.is_file() && !test_plan_files.contains(&tp) {
                test_plan_files.push(tp);
            }
        }
        let default_tp_path = all_biz_repos
            .first()
            .map(|r| resolve_subrepo_change_dir(r, &change_name, change_id).join("test-plan.md"))
            .unwrap_or_else(|| change_root_dir.join("test-plan.md"));
        let has_tp = !test_plan_files.is_empty();
        snap.artifacts.push(OpenSpecArtifactItem {
            id: "test-plan".to_string(),
            label: artifact_zh_label("test-plan").to_string(),
            output_path: "test-plan.md".to_string(),
            preview_text: test_plan_files
                .first()
                .and_then(|p| read_preview_excerpt(p)),
            resolved_path: test_plan_files.first().cloned().or(Some(default_tp_path)),
            all_files: test_plan_files,
            file_metas: Vec::new(),
            status: if has_tp {
                OpenSpecArtifactStatus::Done
            } else if has_proposal {
                OpenSpecArtifactStatus::Ready
            } else {
                OpenSpecArtifactStatus::Blocked
            },
            exists: has_tp,
            requires: vec!["proposal".to_string()],
            skipped: false,
        });

        if !snap.artifacts.is_empty() {
            snap.is_planning_complete = snap
                .artifacts
                .iter()
                .filter(|a| !a.skipped)
                .all(|a| a.status == OpenSpecArtifactStatus::Done);
        }

        let extra_dirs: Vec<PathBuf> = all_biz_repos
            .iter()
            .filter_map(|r| find_subrepo_change_dir(r, &change_name, change_id))
            .chain(std::iter::once(change_root_dir.clone()))
            .collect();
        append_existing_optional_artifacts(&mut snap, &extra_dirs);

        if sub_tasks_files.len() == 1 {
            let (rname, tp) = sub_tasks_files[0].clone();
            let mut parsed = parse_tasks_markdown(&tp);
            for item in &mut parsed {
                item.source_repo = Some(rname.clone());
            }
            snap.done_tasks = parsed.iter().filter(|t| t.done).count();
            snap.total_tasks = parsed.len();
            snap.tasks = parsed;
            snap.tasks_path = Some(tp);
        } else if sub_tasks_files.len() > 1 {
            let mut agg = Vec::new();
            for (rname, tp) in &sub_tasks_files {
                for mut item in parse_tasks_markdown(tp) {
                    item.task_key = format!("{rname}:{}", item.task_key);
                    item.group = if item.group.is_empty() {
                        format!("[{rname}]")
                    } else {
                        format!("[{rname}] {}", item.group)
                    };
                    item.source_repo = Some(rname.clone());
                    agg.push(item);
                }
            }
            snap.done_tasks = agg.iter().filter(|t| t.done).count();
            snap.total_tasks = agg.len();
            snap.tasks = agg;
            snap.tasks_path = Some(sub_tasks_files[0].1.clone());
        } else if tasks_file.is_file() {
            let parsed = parse_tasks_markdown(&tasks_file);
            snap.done_tasks = parsed.iter().filter(|t| t.done).count();
            snap.total_tasks = parsed.len();
            snap.tasks = parsed;
            snap.tasks_path = Some(tasks_file);
        }
    } else {
        // 单仓模式：补充 test-plan.md 自测计划工件（不生成 overall-design.md）
        let mut test_plan_files: Vec<PathBuf> = Vec::new();
        for cand in ["test-plan.md", "self-test.md"] {
            let tp = change_root_dir.join(cand);
            if tp.is_file() {
                test_plan_files.push(tp);
            }
        }
        let has_tp = !test_plan_files.is_empty();
        snap.artifacts.push(OpenSpecArtifactItem {
            id: "test-plan".to_string(),
            label: artifact_zh_label("test-plan").to_string(),
            output_path: "test-plan.md".to_string(),
            preview_text: test_plan_files
                .first()
                .and_then(|p| read_preview_excerpt(p)),
            resolved_path: test_plan_files
                .first()
                .cloned()
                .or_else(|| Some(change_root_dir.join("test-plan.md"))),
            all_files: test_plan_files,
            file_metas: Vec::new(),
            status: if has_tp {
                OpenSpecArtifactStatus::Done
            } else if has_proposal {
                OpenSpecArtifactStatus::Ready
            } else {
                OpenSpecArtifactStatus::Blocked
            },
            exists: has_tp,
            requires: vec!["proposal".to_string()],
            skipped: false,
        });
        if !snap.artifacts.is_empty() {
            snap.is_planning_complete = snap
                .artifacts
                .iter()
                .filter(|a| !a.skipped)
                .all(|a| a.status == OpenSpecArtifactStatus::Done);
        }
        append_existing_optional_artifacts(&mut snap, &[change_root_dir.clone()]);

        if tasks_file.is_file() {
            let parsed = parse_tasks_markdown(&tasks_file);
            snap.done_tasks = parsed.iter().filter(|t| t.done).count();
            snap.total_tasks = parsed.len();
            snap.tasks = parsed;
            snap.tasks_path = Some(tasks_file);
        }
    }

    populate_snapshot_artifact_file_metas(&mut snap, &root, all_biz_repos, is_multi_repo);
    snap
}

fn scan_active_changes(spec_root: &Path) -> Vec<String> {
    let changes_dir = spec_root.join("openspec").join("changes");
    let Ok(entries) = fs::read_dir(&changes_dir) else {
        return Vec::new();
    };
    let mut items: Vec<(u64, String)> = Vec::new();
    for e in entries.flatten() {
        let p = e.path();
        if !p.is_dir() {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        if name == "archive" || name.starts_with('.') {
            continue;
        }
        let mtime = fs::metadata(&p)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        items.push((mtime, name));
    }
    items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    items.into_iter().map(|(_, n)| n).collect()
}

fn fallback_artifact_path(spec_root: &Path, change: &str, id: &str) -> Option<PathBuf> {
    let base = spec_root.join("openspec").join("changes").join(change);
    match id {
        "proposal" => Some(base.join("proposal.md")),
        "overall-design" => Some(base.join("overall-design.md")),
        "design-constraints" => Some(base.join("design-constraints.md")),
        "design" => Some(base.join("design.md")),
        "tasks" => Some(base.join("tasks.md")),
        "test-plan" => Some(base.join("test-plan.md")),
        "changes-sql" => Some(base.join("changes.sql")),
        "config-changes" => Some(base.join("config-changes.properties")),
        "specs" => first_markdown_in(&base.join("specs")),
        _ => None,
    }
}

fn first_markdown_in(dir: &Path) -> Option<PathBuf> {
    collect_all_markdown_in(dir).into_iter().next()
}

fn collect_all_markdown_in(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    collect_markdown_recursive(dir, &mut out);
    out.sort();
    out
}

fn collect_markdown_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_markdown_recursive(&p, out);
        } else if p.extension().and_then(|s| s.to_str()) == Some("md") {
            out.push(p);
        }
    }
}

fn collect_artifact_files(
    spec_root: &Path,
    change: &str,
    id: &str,
    resolved: Option<&PathBuf>,
) -> Vec<PathBuf> {
    let base = spec_root.join("openspec").join("changes").join(change);
    if id == "specs" {
        let list = collect_all_markdown_in(&base.join("specs"));
        if !list.is_empty() {
            return list;
        }
    }
    if let Some(p) = resolved
        && p.is_file()
    {
        return vec![p.clone()];
    }
    Vec::new()
}

fn read_preview_excerpt(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let lines: Vec<&str> = raw
        .lines()
        .skip_while(|l| l.trim().is_empty())
        .take(18)
        .collect();
    if lines.is_empty() {
        return None;
    }
    Some(truncate_chars(&lines.join("\n"), 800))
}

fn append_existing_optional_artifacts(
    snap: &mut OpenSpecWorkspaceSnapshot,
    search_dirs: &[PathBuf],
) {
    let optional_specs: &[(&str, &str, &[&str])] = &[
        ("design-constraints", "design-constraints.md", &["design-constraints.md"]),
        ("changes-sql", "changes.sql", &["changes.sql"]),
        (
            "config-changes",
            "config-changes.*",
            &[
                "config-changes.properties",
                "config-changes.yaml",
                "config-changes.yml",
                "config-changes.json",
            ],
        ),
    ];
    for (id, output_path, candidates) in optional_specs {
        let mut files = Vec::new();
        for dir in search_dirs {
            for cand in *candidates {
                let p = dir.join(cand);
                if p.is_file() && !files.contains(&p) {
                    files.push(p);
                }
            }
        }
        if !files.is_empty() {
            let first = files.first().cloned();
            snap.artifacts.push(OpenSpecArtifactItem {
                id: (*id).to_string(),
                label: artifact_zh_label(id).to_string(),
                output_path: (*output_path).to_string(),
                preview_text: first.as_deref().and_then(read_preview_excerpt),
                resolved_path: first,
                all_files: files,
                file_metas: Vec::new(),
                status: OpenSpecArtifactStatus::Done,
                exists: true,
                requires: Vec::new(),
                skipped: false,
            });
        }
    }
}

fn path_starts_with_compat(path: &Path, base: &Path) -> bool {
    if path.starts_with(base) {
        return true;
    }
    match (fs::canonicalize(path), fs::canonicalize(base)) {
        (Ok(cp), Ok(cb)) => cp.starts_with(cb),
        _ => false,
    }
}

fn strip_prefix_compat(path: &Path, base: &Path) -> Option<PathBuf> {
    if let Ok(rel) = path.strip_prefix(base) {
        return Some(rel.to_path_buf());
    }
    let cp = fs::canonicalize(path).ok()?;
    let cb = fs::canonicalize(base).ok()?;
    cp.strip_prefix(cb).ok().map(Path::to_path_buf)
}

fn match_longest_repo_prefix<'a>(file_path: &Path, repos: &'a [PathBuf]) -> Option<&'a PathBuf> {
    repos
        .iter()
        .filter(|repo| path_starts_with_compat(file_path, repo))
        .max_by_key(|repo| (repo.components().count(), repo.as_os_str().len()))
}

fn join_normal_components_after_openspec_changes(path: &Path) -> Option<String> {
    let comps: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(os) => os.to_str().map(str::to_string),
            _ => None,
        })
        .collect();
    for i in 0..comps.len() {
        if comps.get(i).map(String::as_str) == Some("openspec")
            && comps.get(i + 1).map(String::as_str) == Some("changes")
            && i + 3 < comps.len()
        {
            return Some(comps[i + 3..].join("/"));
        }
    }
    None
}

fn extract_change_rel_path(file_path: &Path, base_dir: Option<&Path>) -> String {
    if let Some(base) = base_dir
        && let Some(under_base) = strip_prefix_compat(file_path, base)
    {
        if let Some(rel) = join_normal_components_after_openspec_changes(&under_base) {
            return rel;
        }
        let fallback_under_base: Vec<String> = under_base
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(os) => os.to_str().map(str::to_string),
                _ => None,
            })
            .collect();
        if !fallback_under_base.is_empty() {
            return fallback_under_base.join("/");
        }
    }
    if let Some(rel) = join_normal_components_after_openspec_changes(file_path) {
        return rel;
    }
    file_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string()
}

fn build_artifact_file_meta(
    file_path: &Path,
    spec_root: &Path,
    all_biz_repos: &[PathBuf],
    mark_spec_root: bool,
) -> OpenSpecArtifactFileMeta {
    if let Some(matched_repo) = match_longest_repo_prefix(file_path, all_biz_repos) {
        let repo_name = matched_repo
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let rel_path = extract_change_rel_path(file_path, Some(matched_repo.as_path()));
        return OpenSpecArtifactFileMeta {
            path: file_path.to_path_buf(),
            repo_name,
            rel_path,
        };
    }

    let in_spec_root = path_starts_with_compat(file_path, spec_root);
    let repo_name = if mark_spec_root && in_spec_root {
        spec_root
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    } else {
        None
    };
    let rel_path = extract_change_rel_path(file_path, in_spec_root.then_some(spec_root));
    OpenSpecArtifactFileMeta {
        path: file_path.to_path_buf(),
        repo_name,
        rel_path,
    }
}

fn populate_snapshot_artifact_file_metas(
    snap: &mut OpenSpecWorkspaceSnapshot,
    spec_root: &Path,
    all_biz_repos: &[PathBuf],
    is_multi_repo: bool,
) {
    let is_external_spec_root = !all_biz_repos.is_empty()
        && !all_biz_repos.iter().any(|r| same_dir_path(r, spec_root));
    let mark_spec_root = is_multi_repo || is_external_spec_root;
    for art in &mut snap.artifacts {
        art.file_metas = art
            .all_files
            .iter()
            .map(|p| build_artifact_file_meta(p, spec_root, all_biz_repos, mark_spec_root))
            .collect();
    }
}

fn artifact_zh_label(id: &str) -> &'static str {
    match id {
        "proposal" => "需求提案 (proposal)",
        "overall-design" => "全局技术方案 (overall-design)",
        "design-constraints" => "跨仓约束 (design-constraints)",
        "specs" => "规格与协议 (specs)",
        "design" => "技术方案 (design)",
        "tasks" => "实施清单 (tasks)",
        "test-plan" => "自测计划 (test-plan)",
        "changes-sql" => "数据库变更 (changes.sql)",
        "config-changes" => "配置变更 (config-changes)",
        _ => "文档工件",
    }
}

pub fn has_skip_specs_flag(change_dir: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(change_dir.join(".openspec.yaml")) else {
        return false;
    };
    raw.lines().any(|line| {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        trimmed == "skip_specs: true" || trimmed == "skip_specs:true"
    })
}

fn default_artifact_requires(id: &str) -> Vec<String> {
    match id {
        "specs" | "design" => vec!["proposal".to_string()],
        "tasks" => vec!["specs".to_string(), "design".to_string()],
        _ => Vec::new(),
    }
}

/// 列出本机注册的 OpenSpec Stores
pub fn list_openspec_stores() -> Vec<OpenSpecStoreEntry> {
    if resolve_executable_in_env("openspec").is_none() {
        return Vec::new();
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let Ok(out) = run_openspec_cmd(&cwd, &["store", "list", "--json"]) else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let Ok(val) = serde_json::from_slice::<Value>(&out.stdout) else {
        return Vec::new();
    };
    let Some(arr) = val.get("stores").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let id = item.get("id").and_then(|v| v.as_str())?.trim().to_string();
            let path_str = item.get("path").and_then(|v| v.as_str())?.trim();
            let path = PathBuf::from(path_str);
            if id.is_empty() || !path.is_dir() {
                None
            } else {
                Some(OpenSpecStoreEntry { id, path })
            }
        })
        .collect()
}

/// 汇总指定 OpenSpec 根目录下所有活跃 Change 的概览状态
pub fn list_openspec_change_summaries(spec_root: &Path) -> Vec<OpenSpecChangeSummary> {
    let changes = scan_active_changes(spec_root);
    let mut out = Vec::with_capacity(changes.len());
    for name in changes {
        let dir = spec_root.join("openspec").join("changes").join(&name);
        let skip_specs = has_skip_specs_flag(&dir);
        let tasks = parse_tasks_markdown(&dir.join("tasks.md"));
        let done_tasks = tasks.iter().filter(|t| t.done).count();
        let total_tasks = tasks.len();
        let title = extract_proposal_title_from_file(&dir.join("proposal.md"));
        let has_prop = dir.join("proposal.md").is_file();
        let has_design = dir.join("design.md").is_file();
        let has_specs = !collect_all_markdown_in(&dir.join("specs")).is_empty();
        let has_tasks = dir.join("tasks.md").is_file();
        let planning_complete = if skip_specs {
            has_prop && has_tasks
        } else {
            has_prop && has_specs && has_design && has_tasks
        };
        let updated_at = fs::metadata(&dir)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        out.push(OpenSpecChangeSummary {
            name,
            title,
            spec_root: spec_root.to_path_buf(),
            schema_name: "spec-driven".to_string(),
            skip_specs,
            done_tasks,
            total_tasks,
            planning_complete,
            updated_at,
        });
    }
    out
}

/// 归一化任务文本（去首尾空白、折叠连续空白、转小写）
pub fn normalize_task_text(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

/// 从 Markdown 任务文本提取稳定锚点 Key（优先数字编号如 `1.1`，否则截取归一化文本前 48 字符）
pub fn extract_task_key(text: &str) -> String {
    let trimmed = text.trim();
    let candidate = trimmed
        .strip_prefix('[')
        .and_then(|s| s.split_once(']'))
        .map(|(inner, _)| inner.trim())
        .unwrap_or_else(|| {
            trimmed
                .split(|c: char| c.is_whitespace() || matches!(c, ':' | '：' | ')' | '、'))
                .next()
                .unwrap_or("")
                .trim_end_matches('.')
        });
    if !candidate.is_empty()
        && candidate.chars().any(|c| c.is_ascii_digit())
        && candidate.chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        return candidate.to_string();
    }
    let norm = normalize_task_text(trimmed);
    norm.chars().take(48).collect()
}

fn parse_task_line(line: &str) -> Option<(String, String, bool, String)> {
    let trimmed = line.trim_start();
    let indent_len = line.len() - trimmed.len();
    let indent = line[..indent_len].to_string();
    for (prefix, done) in [
        ("- [ ] ", false),
        ("* [ ] ", false),
        ("- [x] ", true),
        ("- [X] ", true),
        ("* [x] ", true),
        ("* [X] ", true),
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let text = rest.trim().to_string();
            if !text.is_empty() {
                let bullet = prefix.chars().next().unwrap_or('-').to_string();
                return Some((indent, bullet, done, text));
            }
        }
    }
    None
}

pub fn parse_tasks_markdown(path: &Path) -> Vec<OpenSpecTaskItem> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    parse_tasks_markdown_str(&raw)
}

fn parse_tasks_markdown_str(raw: &str) -> Vec<OpenSpecTaskItem> {
    let mut current_group = "默认分组".to_string();
    let mut items = Vec::new();
    let mut seen_keys: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if let Some(h) = trimmed
            .strip_prefix("### ")
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| trimmed.strip_prefix("# "))
        {
            let g = h.trim();
            if !g.is_empty() {
                current_group = g.to_string();
            }
            continue;
        }
        if let Some((_, _, done, text)) = parse_task_line(line) {
            let base_key = extract_task_key(&text);
            let count = seen_keys.entry(base_key.clone()).or_insert(0);
            *count += 1;
            let task_key = if *count == 1 {
                base_key
            } else {
                format!("{base_key}~{}", *count)
            };
            items.push(OpenSpecTaskItem {
                task_key,
                group: current_group.clone(),
                text,
                done,
                line_idx: idx,
                source_repo: None,
            });
        }
    }
    items
}

/// 仅替换单行任务项行首的复选框前缀（完整保留缩进、项目符号、标题内标记及原行尾换行）
fn replace_task_line_checkbox(line: &str, key: &str, to_done: bool) -> Result<String> {
    let trimmed = line.trim_start();
    let indent = &line[..line.len() - trimmed.len()];
    let candidates: &[(&str, &str)] = if to_done {
        &[("- [ ] ", "- [x] "), ("* [ ] ", "* [x] ")]
    } else {
        &[
            ("- [x] ", "- [ ] "),
            ("- [X] ", "- [ ] "),
            ("* [x] ", "* [ ] "),
            ("* [X] ", "* [ ] "),
        ]
    };
    for (old_prefix, new_prefix) in candidates {
        if let Some(rest) = trimmed.strip_prefix(old_prefix) {
            return Ok(format!("{indent}{new_prefix}{rest}"));
        }
    }
    bail!(
        "tasks.md 中任务 #{key} 行首未命中预期{}复选框前缀",
        if to_done { "未完成" } else { "已完成" }
    )
}

/// 审查结论按看板使用的任务键定位，校验标题、分组和勾选状态。
pub fn check_openspec_review_task(
    path: &Path,
    key: &str,
    title: &str,
    group: &str,
    mark_done: bool,
) -> Result<()> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("读取 tasks.md 失败: {}", path.display()))?;
    let rows = parse_tasks_markdown_str(&raw);
    let mut matches = rows.iter().filter(|row| row.task_key == key);
    let row = matches.next().with_context(|| format!("tasks.md 中没有唯一任务 #{key}"))?;
    if matches.next().is_some() || row.text != title || row.group != group || row.done {
        bail!("tasks.md 中任务 #{key} 的标题、分组或勾选状态已变更，或任务编号有歧义");
    }
    if mark_done {
        let mut lines: Vec<String> = raw.split_inclusive('\n').map(str::to_string).collect();
        let line = lines
            .get_mut(row.line_idx)
            .with_context(|| format!("tasks.md 中任务 #{key} 行号越界"))?;
        *line = replace_task_line_checkbox(line, key, true)?;
        arbiter_workspace::atomic_write_bytes(path, lines.concat().as_bytes(), false)?;
    }
    Ok(())
}

/// 回滚单条已勾选的审查任务（仅将行首 `[x]`/`[X]` 原子恢复为 `[ ]`，保留标题/缩进/换行并校验标题与分组）
pub fn uncheck_openspec_review_task(
    path: &Path,
    key: &str,
    title: &str,
    group: &str,
) -> Result<()> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("读取 tasks.md 失败: {}", path.display()))?;
    let rows = parse_tasks_markdown_str(&raw);
    let mut matches = rows.iter().filter(|row| row.task_key == key);
    let row = matches.next().with_context(|| format!("tasks.md 中没有唯一任务 #{key}"))?;
    if matches.next().is_some() || row.text != title || row.group != group {
        bail!("tasks.md 中任务 #{key} 的标题或分组已变更，或任务编号有歧义");
    }
    if !row.done {
        return Ok(());
    }
    let mut lines: Vec<String> = raw.split_inclusive('\n').map(str::to_string).collect();
    let line = lines
        .get_mut(row.line_idx)
        .with_context(|| format!("tasks.md 中任务 #{key} 行号越界"))?;
    *line = replace_task_line_checkbox(line, key, false)?;
    arbiter_workspace::atomic_write_bytes(path, lines.concat().as_bytes(), false)?;
    Ok(())
}

fn find_task_line_index(lines: &[String], task_key: &str, fallback_text: &str) -> Option<usize> {
    let mut seen_keys: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut norm_match: Option<usize> = None;
    let target_norm = normalize_task_text(fallback_text);
    for (idx, line) in lines.iter().enumerate() {
        let Some((_, _, _, text)) = parse_task_line(line) else {
            continue;
        };
        let base_key = extract_task_key(&text);
        let count = seen_keys.entry(base_key.clone()).or_insert(0);
        *count += 1;
        let unique_key = if *count == 1 {
            base_key
        } else {
            format!("{base_key}~{}", *count)
        };
        if unique_key == task_key {
            return Some(idx);
        }
        if !target_norm.is_empty()
            && norm_match.is_none()
            && normalize_task_text(&text) == target_norm
        {
            norm_match = Some(idx);
        }
    }
    norm_match
}

/// 按稳定 task_key（或归一化文本兜底）设置 tasks.md 中对应任务的完成状态（保留原行结构并原子替换）
pub fn set_openspec_task_done_by_key(
    tasks_path: &Path,
    task_key: &str,
    fallback_text: &str,
    done: bool,
) -> Result<bool> {
    let raw = fs::read_to_string(tasks_path)
        .with_context(|| format!("读取 tasks.md 失败: {}", tasks_path.display()))?;
    let split_lines: Vec<String> = raw.split_inclusive('\n').map(str::to_string).collect();
    let plain_lines: Vec<String> = split_lines
        .iter()
        .map(|l| l.trim_end_matches('\n').trim_end_matches('\r').to_string())
        .collect();
    let idx = find_task_line_index(&plain_lines, task_key, fallback_text)
        .with_context(|| format!("未在 tasks.md 中定位到任务: {task_key}"))?;
    let (indent, bullet, _, text) =
        parse_task_line(&plain_lines[idx]).context("目标行不是标准 Markdown 任务项")?;
    let mark = if done { "x" } else { " " };
    let eol = if split_lines[idx].ends_with("\r\n") {
        "\r\n"
    } else if split_lines[idx].ends_with('\n') {
        "\n"
    } else {
        ""
    };
    let mut out_lines = split_lines;
    out_lines[idx] = format!("{indent}{bullet} [{mark}] {text}{eol}");
    let out = out_lines.concat();
    arbiter_workspace::atomic_write_bytes(tasks_path, out.as_bytes(), false)
        .with_context(|| format!("原子写入 tasks.md 失败: {}", tasks_path.display()))?;
    Ok(done)
}

/// 校验任务键/标题/分组唯一性后原子切换单行勾选状态；磁盘已处于目标状态时零写盘返回 `Ok(false)`
fn find_verified_openspec_task_row(
    raw: &str,
    path: &Path,
    key: &str,
    title: &str,
    group: &str,
) -> Result<(usize, bool)> {
    let rows = parse_tasks_markdown_str(raw);
    let mut matches = rows.iter().filter(|row| row.task_key == key);
    let row = matches
        .next()
        .with_context(|| format!("tasks.md 中没有唯一任务 #{key}"))?;
    if matches.next().is_some() {
        bail!("tasks.md 中任务 #{key} 编号有歧义");
    }
    if !title.is_empty() && row.text != title {
        bail!("tasks.md 中任务 #{key} 的标题已变更");
    }
    if !group.is_empty() && row.group != group {
        bail!("tasks.md 中任务 #{key} 的分组已变更");
    }
    let _ = path;
    Ok((row.line_idx, row.done))
}

/// 只读校验 `tasks.md` 中指定任务的编号唯一性、标题、分组及未勾选状态（`done == false`）
pub fn verify_openspec_task_row_ready(
    path: &Path,
    key: &str,
    title: &str,
    group: &str,
) -> Result<()> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("读取 tasks.md 失败: {}", path.display()))?;
    let (_, done) = find_verified_openspec_task_row(&raw, path, key, title, group)?;
    if done {
        bail!("tasks.md 中任务 #{key} 已勾选完成");
    }
    Ok(())
}

pub fn toggle_openspec_task_done_atomic(
    path: &Path,
    key: &str,
    title: &str,
    group: &str,
    target_done: bool,
) -> Result<bool> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("读取 tasks.md 失败: {}", path.display()))?;
    let (line_idx, done) = find_verified_openspec_task_row(&raw, path, key, title, group)?;
    if done == target_done {
        return Ok(false);
    }
    let mut lines: Vec<String> = raw.split_inclusive('\n').map(str::to_string).collect();
    let line = lines
        .get_mut(line_idx)
        .with_context(|| format!("tasks.md 中任务 #{key} 行号越界"))?;
    let content = line.trim_end_matches('\n').trim_end_matches('\r').to_string();
    let eol = &line[content.len()..];
    let replaced = replace_task_line_checkbox(&content, key, target_done)?;
    *line = format!("{replaced}{eol}");
    arbiter_workspace::atomic_write_bytes(path, lines.concat().as_bytes(), false)
        .with_context(|| format!("原子写入 tasks.md 失败: {}", path.display()))?;
    Ok(true)
}

/// 向 tasks.md 追加一条任务（存在对应分组则插在组尾，否则追加新分组），返回新任务条目
pub fn append_openspec_task(
    tasks_path: &Path,
    group: &str,
    text: &str,
) -> Result<OpenSpecTaskItem> {
    let clean_text = text.trim();
    if clean_text.is_empty() {
        bail!("任务内容不能为空");
    }
    let clean_group = if group.trim().is_empty() {
        "待办任务".to_string()
    } else {
        group.trim().to_string()
    };
    if let Some(parent) = tasks_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let raw = if tasks_path.is_file() {
        fs::read_to_string(tasks_path)?
    } else {
        "# Tasks\n\n".to_string()
    };
    let mut lines: Vec<String> = raw.lines().map(str::to_string).collect();

    // 查找匹配的分组标题（先精确匹配 # / ## / ###，未命中则在 ## / ### 中按归一化唯一匹配）
    let mut target_header_idx: Option<usize> = None;
    for (idx, line) in lines.iter().enumerate() {
        let t = line.trim();
        if let Some(h) = t
            .strip_prefix("### ")
            .or_else(|| t.strip_prefix("## "))
            .or_else(|| t.strip_prefix("# "))
            && h.trim().eq_ignore_ascii_case(&clean_group)
        {
            target_header_idx = Some(idx);
            break;
        }
    }
    if target_header_idx.is_none() {
        let norm_target = normalize_task_group_heading(&clean_group);
        if !norm_target.is_empty() {
            let mut norm_matches: Vec<usize> = Vec::new();
            for (idx, line) in lines.iter().enumerate() {
                let t = line.trim();
                if let Some(h) = t.strip_prefix("### ").or_else(|| t.strip_prefix("## "))
                    && normalize_task_group_heading(h) == norm_target
                {
                    norm_matches.push(idx);
                }
            }
            if norm_matches.len() == 1 {
                target_header_idx = Some(norm_matches[0]);
            }
        }
    }

    let bullet_line = format!("- [ ] {clean_text}");
    let inserted_line_idx: usize;
    if let Some(h_idx) = target_header_idx {
        let mut section_end = lines.len();
        for (idx, line) in lines.iter().enumerate().skip(h_idx + 1) {
            let t = line.trim();
            if t.starts_with("# ") || t.starts_with("## ") || t.starts_with("### ") {
                section_end = idx;
                break;
            }
        }
        let mut insert_at = section_end;
        while insert_at > h_idx + 1 && lines[insert_at - 1].trim().is_empty() {
            insert_at -= 1;
        }
        lines.insert(insert_at, bullet_line);
        inserted_line_idx = insert_at;
    } else if !is_manual_acceptance_group(&clean_group) {
        // 新增非人工模块分组时，若文末专属人工验收分组仍处于文档末尾（其后没有同级或更高级非人工标题），
        // 必须插在首个连续末尾人工验收分组标题之前，维持「人工验收独占文末」结构；
        // 连续人工分组（同级或更深层级，如其后附 `### 人工验收（桌面端）` / `#### 验收说明`）保留首个外层位置，不得使其失焦。
        let mut manual_candidate: Option<(usize, usize)> = None;
        let mut fence = MarkdownFenceTracker::new();
        for (idx, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if fence.step(trimmed) {
                continue;
            }
            if let Some((level, heading)) = parse_markdown_heading(trimmed) {
                if is_manual_acceptance_group(heading) {
                    match manual_candidate {
                        Some((_, cand_level)) if level >= cand_level => {}
                        _ => manual_candidate = Some((idx, level)),
                    }
                } else if manual_candidate.is_some_and(|(_, cand_level)| level <= cand_level) {
                    manual_candidate = None;
                }
            }
        }
        if let Some((manual_idx, _)) = manual_candidate {
            let mut block = Vec::new();
            if manual_idx > 0 && !lines[manual_idx - 1].trim().is_empty() {
                block.push(String::new());
            }
            block.push(format!("## {clean_group}"));
            block.push(String::new());
            let bullet_offset = block.len();
            block.push(bullet_line);
            block.push(String::new());
            lines.splice(manual_idx..manual_idx, block);
            inserted_line_idx = manual_idx + bullet_offset;
        } else {
            if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(format!("## {clean_group}"));
            lines.push(String::new());
            lines.push(bullet_line);
            inserted_line_idx = lines.len() - 1;
        }
    } else {
        if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.push(format!("## {clean_group}"));
        lines.push(String::new());
        lines.push(bullet_line);
        inserted_line_idx = lines.len() - 1;
    }

    let mut out = lines.join("\n");
    out.push('\n');

    // 写盘前键稳定性与保真守卫：以实际插入行定位新增项，排除该行后逐项核对原有任务键/标题/分组/勾选状态，
    // 任何漂移（如重复编号抢占既有已完成 `[x]` 键）均 fail-closed 拒绝写入，并提示更换任务编号。
    let target_norm = normalize_task_text(clean_text);
    let old_tasks = parse_tasks_markdown_str(&raw);
    let new_tasks = parse_tasks_markdown_str(&out);
    let mut inserted_matches = new_tasks
        .iter()
        .filter(|t| t.line_idx == inserted_line_idx);
    let Some(inserted_task) = inserted_matches.next() else {
        bail!("插入任务后无法在实际插入行解析到新增任务「{clean_text}」，请检查任务内容格式后重试");
    };
    if inserted_matches.next().is_some()
        || inserted_task.done
        || normalize_task_text(&inserted_task.text) != target_norm
    {
        bail!("插入任务后实际插入行解析异常（「{clean_text}」），请检查任务内容格式后重试");
    }
    let new_existing: Vec<_> = new_tasks
        .iter()
        .filter(|t| t.line_idx != inserted_line_idx)
        .collect();
    if new_existing.len() != old_tasks.len() {
        bail!(
            "插入任务会改变既有任务列表（原 {} 项，写入后其余 {} 项），请更换任务编号后重试",
            old_tasks.len(),
            new_existing.len()
        );
    }
    for (old, new) in old_tasks.iter().zip(new_existing.iter()) {
        if new.task_key != old.task_key
            || normalize_task_text(&new.text) != normalize_task_text(&old.text)
            || new.group != old.group
            || new.done != old.done
        {
            bail!(
                "插入任务会抢占/漂移既有任务键或任务项（原任务：`{}` {} 分组 `{}`「{}」；写入后对应项：`{}` {} 分组 `{}`「{}」），请更换任务编号后重试",
                old.task_key,
                if old.done { "[x]" } else { "[ ]" },
                old.group,
                old.text,
                new.task_key,
                if new.done { "[x]" } else { "[ ]" },
                new.group,
                new.text
            );
        }
    }
    arbiter_workspace::atomic_write_bytes(tasks_path, out.as_bytes(), false)?;

    let parsed = parse_tasks_markdown(tasks_path);
    parsed
        .into_iter()
        .find(|t| t.line_idx == inserted_line_idx)
        .context("写入任务后按实际插入行解析新增任务失败")
}

fn strip_outer_bold(mut s: &str) -> &str {
    loop {
        s = s.trim();
        if let Some(inner) = s.strip_prefix("**").and_then(|v| v.strip_suffix("**")) {
            s = inner;
        } else if let Some(inner) = s.strip_prefix("__").and_then(|v| v.strip_suffix("__")) {
            s = inner;
        } else {
            return s;
        }
    }
}

fn is_zh_numeral_char(ch: char) -> bool {
    matches!(
        ch,
        '零' | '〇' | '一' | '二' | '三' | '四' | '五' | '六' | '七' | '八' | '九' | '十' | '百' | '千'
    )
}

fn strip_leading_numbering_prefix(s: &str) -> &str {
    let s = s.trim_start();
    let digit_end = s
        .char_indices()
        .take_while(|(_, ch)| ch.is_ascii_digit())
        .last()
        .map(|(idx, ch)| idx + ch.len_utf8())
        .unwrap_or(0);
    if digit_end > 0
        && let Some(delim) = s[digit_end..].chars().next()
        && matches!(delim, '.' | '、' | ')' | '）' | ':' | '：')
    {
        return s[digit_end + delim.len_utf8()..].trim_start();
    }
    let zh_end = s
        .char_indices()
        .take_while(|(_, ch)| is_zh_numeral_char(*ch))
        .last()
        .map(|(idx, ch)| idx + ch.len_utf8())
        .unwrap_or(0);
    if zh_end > 0
        && let Some(delim) = s[zh_end..].chars().next()
        && matches!(delim, '.' | '、' | ')' | '）' | ':' | '：')
    {
        return s[zh_end + delim.len_utf8()..].trim_start();
    }
    s
}

fn strip_trailing_paren_notes(mut s: &str) -> &str {
    loop {
        s = s.trim_end();
        let Some((open, close)) = (if s.ends_with('）') {
            Some(('（', '）'))
        } else if s.ends_with(')') {
            Some(('(', ')'))
        } else {
            None
        }) else {
            break;
        };
        let mut depth = 0usize;
        let mut open_idx = None;
        for (idx, ch) in s.char_indices().rev() {
            if ch == close {
                depth += 1;
            } else if ch == open {
                depth -= 1;
                if depth == 0 {
                    open_idx = Some(idx);
                    break;
                }
            }
        }
        let Some(idx) = open_idx else {
            break;
        };
        s = &s[..idx];
    }
    s.trim()
}

fn normalize_task_group_heading(raw: &str) -> String {
    let s = strip_outer_bold(raw);
    let s = strip_trailing_paren_notes(s);
    let s = strip_outer_bold(s);
    let s = strip_leading_numbering_prefix(s);
    let s = strip_outer_bold(s);
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

/// 更新 tasks.md 的指定任务文案并返回该行解析后的任务（含去重键）。
pub fn edit_openspec_task_by_key(
    tasks_path: &Path,
    task_key: &str,
    fallback_text: &str,
    new_text: &str,
) -> Result<OpenSpecTaskItem> {
    let clean = new_text.trim();
    if clean.is_empty() {
        bail!("任务内容不能为空");
    }
    let raw = fs::read_to_string(tasks_path)
        .with_context(|| format!("读取 tasks.md 失败: {}", tasks_path.display()))?;
    let lines: Vec<String> = raw.lines().map(str::to_string).collect();
    let idx = find_task_line_index(&lines, task_key, fallback_text)
        .with_context(|| format!("未在 tasks.md 中定位到任务: {task_key}"))?;
    let out = render_openspec_task_edit(&raw, idx, clean)?;
    let edited = parse_tasks_markdown_str(&out)
        .into_iter()
        .find(|item| item.line_idx == idx)
        .context("编辑任务后解析失败")?;
    arbiter_workspace::atomic_write_bytes(tasks_path, out.as_bytes(), false)?;
    Ok(edited)
}

/// 在清单写入前验证原任务身份及其他行的解析键，返回校验过的完整清单。
pub fn prepare_openspec_task_edit(
    tasks_path: &Path,
    task_key: &str,
    old_title: &str,
    old_group: &str,
    new_title: &str,
) -> Result<(OpenSpecTaskItem, String)> {
    if new_title.contains(['\n', '\r']) {
        bail!("任务文案必须为单行");
    }
    let raw = fs::read_to_string(tasks_path)
        .with_context(|| format!("读取 tasks.md 失败: {}", tasks_path.display()))?;
    let before = parse_tasks_markdown_str(&raw);
    let mut matches = before.iter().filter(|item| item.task_key == task_key);
    let original = matches
        .next()
        .with_context(|| format!("tasks.md 中未找到任务 #{task_key}"))?;
    if matches.next().is_some() || original.text != old_title || original.group != old_group {
        bail!("任务 #{task_key} 的任务键、标题或分组已变化，请刷新后重试");
    }

    let out = render_openspec_task_edit(&raw, original.line_idx, new_title)?;
    let after = parse_tasks_markdown_str(&out);
    let edited = after
        .iter()
        .find(|item| item.line_idx == original.line_idx)
        .context("编辑任务后解析失败")?;
    let key_conflict = after
        .iter()
        .filter(|item| item.task_key == edited.task_key)
        .count()
        != 1;
    let other_keys_changed = before.len() != after.len()
        || before.iter().zip(&after).any(|(old, new)| {
            old.line_idx != original.line_idx
                && (old.line_idx != new.line_idx || old.task_key != new.task_key)
        });
    if key_conflict || other_keys_changed {
        bail!("编辑会使任务键产生歧义，请保留原编号，或使用不改变其他任务身份的编号");
    }
    Ok((edited.clone(), out))
}

fn render_openspec_task_edit(raw: &str, idx: usize, clean: &str) -> Result<String> {
    let mut lines: Vec<&str> = raw.split_inclusive('\n').collect();
    let old_line = lines[idx];
    let (indent, bullet, done, _) =
        parse_task_line(old_line).context("目标行不是标准 Markdown 任务项")?;
    let mark = if done { "x" } else { " " };
    let ending = if old_line.ends_with("\r\n") {
        "\r\n"
    } else if old_line.ends_with('\n') {
        "\n"
    } else {
        ""
    };
    let edited = format!("{indent}{bullet} [{mark}] {clean}{ending}");
    lines[idx] = &edited;
    Ok(lines.concat())
}

/// 从 tasks.md 删除指定任务行
pub fn delete_openspec_task_by_key(
    tasks_path: &Path,
    task_key: &str,
    fallback_text: &str,
) -> Result<()> {
    let raw = fs::read_to_string(tasks_path)
        .with_context(|| format!("读取 tasks.md 失败: {}", tasks_path.display()))?;
    let mut lines: Vec<String> = raw.lines().map(str::to_string).collect();
    let idx = find_task_line_index(&lines, task_key, fallback_text)
        .with_context(|| format!("未在 tasks.md 中定位到任务: {task_key}"))?;
    lines.remove(idx);
    let mut out = lines.join("\n");
    if raw.ends_with('\n') && !out.is_empty() {
        out.push('\n');
    }
    fs::write(tasks_path, out)?;
    Ok(())
}

/// 切换 tasks.md 中指定行号的复选框状态（[ ] <-> [x]）
pub fn toggle_openspec_task_in_file(tasks_path: &Path, line_idx: usize) -> Result<bool> {
    let raw = fs::read_to_string(tasks_path)
        .with_context(|| format!("读取 tasks.md 失败: {}", tasks_path.display()))?;
    let mut lines: Vec<String> = raw.lines().map(str::to_string).collect();
    let line = lines
        .get_mut(line_idx)
        .context("目标任务行号已失效，请刷新 OpenSpec 面板")?;
    let now_done = if line.contains("- [ ] ") {
        *line = line.replacen("- [ ] ", "- [x] ", 1);
        true
    } else if line.contains("* [ ] ") {
        *line = line.replacen("* [ ] ", "* [x] ", 1);
        true
    } else if line.contains("- [x] ") {
        *line = line.replacen("- [x] ", "- [ ] ", 1);
        false
    } else if line.contains("- [X] ") {
        *line = line.replacen("- [X] ", "- [ ] ", 1);
        false
    } else {
        bail!("该行不是标准 Markdown 任务项");
    };
    let mut out = lines.join("\n");
    if raw.ends_with('\n') {
        out.push('\n');
    }
    fs::write(tasks_path, out)?;
    Ok(now_done)
}

/// 声明用户全局规则与仓库规则优先级的公共提示头
fn openspec_rule_priority_header() -> &'static str {
    "> **规则优先级声明**：用户全局规则与仓库规则优先级高于 Arbiter 内置流程模板；未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试。\n"
}

/// 构造单条 OpenSpec Task 的精准 AI 派发提示词
pub fn build_openspec_single_task_prompt(
    spec_root: &Path,
    change: &str,
    group: &str,
    task_text: &str,
) -> String {
    let change_dir = spec_root.join("openspec").join("changes").join(change);
    let group_part = if group.trim().is_empty() {
        String::new()
    } else {
        format!("（所属分组: {group}）")
    };
    format!(
        "[OpenSpec 单项实施 · Change: {change}]\n\
         {}\n\
         规范目录: `{}`（参考其中的 proposal.md、specs/**/*.md、design.md 与 tasks.md）\n\n\
         请完成以下实施任务{group_part}：\n\
         - [ ] {task_text}\n\n\
         要求：\n\
         1. 严格遵循设计规范与代码风格完成实现，执行编译与静态校验（未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试）；\n\
         2. 完成后请在 `tasks.md` 中将此项勾选为 `- [x]`，并汇报改动与校验结果。",
        openspec_rule_priority_header().trim_end(),
        change_dir.display()
    )
}

/// 获取指定工件或阶段（apply / archive）的 OpenSpec 协同提示词指令
pub fn fetch_openspec_instructions(
    spec_root: &Path,
    change: &str,
    phase_or_artifact: &str,
) -> String {
    if resolve_executable_in_env("openspec").is_some()
        && let Ok(out) = run_openspec_cmd(
            spec_root,
            &[
                "instructions",
                phase_or_artifact,
                "--change",
                change,
                "--no-color",
            ],
        )
        && out.status.success()
    {
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !stdout.is_empty() {
            return format!(
                "[OpenSpec 协同工作流 · Change: {change} · Stage: {phase_or_artifact}]\n\
                 {}\n\
                 OpenSpec 仓库路径: {}\n\n{}",
                openspec_rule_priority_header().trim_end(),
                spec_root.display(),
                truncate_chars(&stdout, 3800)
            );
        }
    }

    let change_dir = spec_root.join("openspec").join("changes").join(change);
    let config_hint = fs::read_to_string(spec_root.join("openspec").join("config.yaml"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|s| {
            format!(
                "\n\n[团队 OpenSpec config.yaml 规范（项目规范优先级高于 Arbiter 内置通用默认模板）]\n{}",
                s.trim()
            )
        })
        .unwrap_or_default();

    if phase_or_artifact == "apply" {
        format!(
            "[OpenSpec 规范实施 · Change: {change}]\n\
             {}\n\
             请严格阅读并遵循变更目录下的 `proposal.md`、`specs/**/*.md`、`design.md` 与 `tasks.md`（位于 `{}`）：\n\
             1. 逐项完成 `tasks.md` 中未勾选 `- [ ]` 的开发任务，执行编译与静态校验（未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试）；\n\
             2. 每完成一项立即将该项更新为 `- [x]`；\n\
             3. 完成后汇报改动与校验结果。{config_hint}",
            openspec_rule_priority_header().trim_end(),
            change_dir.display()
        )
    } else {
        format!(
            "[OpenSpec 工件编写 · Change: {change} · Artifact: {phase_or_artifact}]\n\
             {}\n\
             请在 `{}` 下生成或完善 `{phase_or_artifact}` 工件，务必遵循团队规范。{config_hint}",
            openspec_rule_priority_header().trim_end(),
            change_dir.display()
        )
    }
}

fn parse_markdown_fence_open(trimmed: &str) -> Option<(char, usize)> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    if first == '`' && trimmed[count..].contains('`') {
        return None;
    }
    Some((first, count))
}

fn is_markdown_fence_close(trimmed: &str, fence_ch: char, fence_len: usize) -> bool {
    if !trimmed.starts_with(fence_ch) {
        return false;
    }
    let count = trimmed.chars().take_while(|&c| c == fence_ch).count();
    count >= fence_len && trimmed[count..].trim().is_empty()
}

fn strip_non_goals_sections(content: &str) -> String {
    let mut out = String::with_capacity(content.len());
    let mut active_fence: Option<(char, usize)> = None;
    let mut skipping_non_goals = false;

    for line in content.lines() {
        let line_no_cr = line.trim_end_matches('\r');
        let trimmed = line_no_cr.trim_start();

        if let Some((fch, flen)) = active_fence {
            if is_markdown_fence_close(trimmed, fch, flen) {
                active_fence = None;
            }
            if !skipping_non_goals {
                out.push_str(line_no_cr);
                out.push('\n');
            }
            continue;
        }

        if let Some((fch, flen)) = parse_markdown_fence_open(trimmed) {
            active_fence = Some((fch, flen));
            if !skipping_non_goals {
                out.push_str(line_no_cr);
                out.push('\n');
            }
            continue;
        }

        if let Some(rest) = line_no_cr.trim_end().strip_prefix("## ") {
            let heading_lower = rest.trim().to_ascii_lowercase();
            skipping_non_goals = matches!(
                heading_lower.as_str(),
                "non-goals" | "非目标" | "非目标范围"
            );
            if skipping_non_goals {
                continue;
            }
        }

        if !skipping_non_goals {
            out.push_str(line_no_cr);
            out.push('\n');
        }
    }

    out
}

fn is_repo_boundary_excluded(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '/' | '-')
}

fn proposal_mentions_repo_name(stripped_proposal: &str, repo_name: &str) -> bool {
    if repo_name.is_empty() {
        return false;
    }
    if repo_name.chars().count() < 3 {
        let backticked = format!("`{repo_name}`");
        return stripped_proposal.contains(&backticked);
    }
    for (idx, _) in stripped_proposal.match_indices(repo_name) {
        let prev_ok = stripped_proposal[..idx]
            .chars()
            .next_back()
            .is_none_or(|c| !is_repo_boundary_excluded(c));
        if !prev_ok {
            continue;
        }
        let next_ok = stripped_proposal[idx + repo_name.len()..]
            .chars()
            .next()
            .is_none_or(|c| !is_repo_boundary_excluded(c));
        if next_ok {
            return true;
        }
    }
    false
}

/// 零耗时本地静态预检：检查是否 0 业务仓，以及 proposal 正文是否提及未挂载的候选非参考仓
pub fn precheck_plan_repos(
    business_repo_count: usize,
    proposal_content: &str,
    unmounted_candidates: &[CandidateRepoInfo],
) -> PlanRepoPrecheckResult {
    let stripped = strip_non_goals_sections(proposal_content);
    let mut seen_names: HashSet<&str> = HashSet::new();
    let mut mentioned_unmounted_repos = Vec::new();

    for cand in unmounted_candidates {
        if cand.is_ref_repo || cand.name.is_empty() {
            continue;
        }
        if !seen_names.insert(cand.name.as_str()) {
            continue;
        }
        if proposal_mentions_repo_name(&stripped, &cand.name) {
            mentioned_unmounted_repos.push(cand.clone());
        }
    }

    PlanRepoPrecheckResult {
        zero_business_repos: business_repo_count == 0,
        mentioned_unmounted_repos,
    }
}

/// 生成未挂载候选仓清单与双模式仓库范围自检指令片段
pub fn openspec_repo_scope_audit_section(scope_ctx: &RepoScopeDispatchContext) -> String {
    openspec_repo_scope_audit_section_for_target(scope_ctx, None)
}

fn openspec_repo_scope_audit_section_for_target(
    scope_ctx: &RepoScopeDispatchContext,
    overall_design_target: Option<(&Path, bool)>,
) -> String {
    let mut lines = Vec::new();
    lines.push("\n## 仓库范围自检与未挂载候选仓清单（Worktree 协同规范）".to_string());

    if scope_ctx.candidate_repos.is_empty() {
        lines.push("- **未挂载候选仓清单**：当前无未挂载候选仓。".to_string());
    } else {
        lines.push("- **未挂载候选仓清单**（已排除已挂载业务仓与 SpecHub；聚合根下未挂载仓天然按绝对路径只读可读，严禁建 symlink）：".to_string());
        for cand in &scope_ctx.candidate_repos {
            lines.push(format!(
                "  - `{}`: 相对路径 `{}` · 绝对路径 `{}`",
                cand.name,
                cand.rel_path.display(),
                cand.abs_path.display()
            ));
        }
    }

    if scope_ctx.auto_mount_missing_repos {
        lines.push(
            "- **漏选仓处理策略（自动补充模式）**：\n  \
             - 聚合根下未挂载候选仓天然按绝对路径只读可读（严禁创建 symlink，仅需只读查阅接口或实现模式时直接按上方绝对路径读取即可，无需申报或挂载）；\n  \
             - 仅当在 Phase 1 代码勘察中确认某候选仓**必须修改代码**时，允许直接调用 `arbiter-ctl repo add <repo>` 挂载该业务仓（读取返回 JSON 中的 `primary_repo`、`is_multi_repo`、`overall_design_path`），并同步调用 `arbiter-ctl repo suggest <repo> --kind auto-mounted --reason \"...\"` 记录审计条目，随后基于最新全量业务仓一次性出齐方案。"
                .to_string(),
        );
    } else {
        lines.push(
            "- **漏选仓处理策略（手动确认模式）**：\n  \
             - 聚合根下未挂载候选仓天然按绝对路径只读可读（严禁创建 symlink，仅需只读查阅接口或实现模式时直接按上方绝对路径读取即可，无需申报或挂载）；\n  \
             - 仅当发现漏选候选仓需要修改代码时，必须执行 `arbiter-ctl repo suggest <repo> --kind missing --pause --reason \"...\"` 上报，**严禁写入任何方案文件**（含 `overall-design.md`、`design.md`、`specs/`、`tasks.md`、`test-plan.md`），直接向用户汇报并暂停等待确认。"
                .to_string(),
        );
    }

    let overall_target_rule = match overall_design_target {
        Some((target, true)) => format!(
            "仅当有效需改造业务仓数 `>= 2` 时统一在外部规范总仓（SpecHub）变更目录落盘 `overall-design.md`（`{}`）",
            target.display()
        ),
        Some((target, false)) => format!(
            "仅当有效需改造业务仓数 `>= 2` 时统一在主业务仓变更目录落盘 `overall-design.md`（`{}`）",
            target.display()
        ),
        None => "仅当有效需改造业务仓数 `>= 2` 时按实际目标落盘 `overall-design.md`（存在外部 SpecHub 时为 SpecHub 变更目录，否则为主业务仓变更目录）".to_string(),
    };
    lines.push(
        format!(
            "- **多选仓安全铁律（双模式通用）**：若发现某个已挂载业务仓完全无需改动，**严禁 AI 自动执行 `arbiter-ctl repo remove` 或传 `--force`**，仅允许执行 `arbiter-ctl repo suggest <repo> --kind redundant --reason \"...\"` 交由用户决定。\n\
         - **冗余仓文档收口铁律（双模式通用）**：\n  \
           - 上报 `--kind redundant` 的仓库**严禁在其目录生成任何规划文档**（`design.md`、`overall-design.md`、`specs/`、`tasks.md`、`test-plan.md` 等）；\n  \
           - 保留仓的规划文档**严禁提及该冗余仓的改造内容，也严禁写入“需卸载/移除 Worktree”等运维描述**（若仅涉及跨仓只读接口/上下游契约依赖，直接按只读依赖说明，同样**严禁提及卸载/移除 Worktree**）；\n  \
           - **有效业务仓判定 `overall-design.md`**：按扣除 `--kind redundant` 后的**有效需改造业务仓数**判定是否生成 `overall-design.md`——若扣除冗余仓后仅剩 **1 个有效业务仓**，**严禁生成 `overall-design.md`**（{overall_target_rule}）。"
        ),
    );

    lines.join("\n")
}

/// 将 `openspec instructions <stage> --json` 完整上下文落盘为文件，并构造不刷屏的短派发指令
pub fn prepare_openspec_stage_dispatch(
    spec_root: &Path,
    change: &str,
    stage: &str,
    prompt_dir: &Path,
    user_brief: Option<&str>,
) -> Result<(PathBuf, String)> {
    prepare_openspec_stage_dispatch_ex(spec_root, change, stage, prompt_dir, user_brief, &[], None)
}

fn openspec_chinese_doc_constraints_section() -> &'static str {
    "\n## 文档中文化与结构锚点规范（必须遵守）\n\
     - **强制保留英文**：Change 目录 `slug`、Git 分支名，以及 `openspec validate` 硬性要求的英文结构锚点（`## Why`、`## What Changes`、`## Purpose`、`## ADDED|MODIFIED|REMOVED|RENAMED Requirements`、`### Requirement:`、`#### Scenario:`、`WHEN`、`THEN`）；\n\
     - **强制使用中文**：所有文档 H1 标题、`design.md`/`overall-design.md`/`tasks.md`/`test-plan.md` 章节标题，以及 `spec.md` 内的 Requirement 名称与 Scenario 名称（如 `### Requirement: <中文能力名>`、`#### Scenario: <中文场景名>`）；\n\
     - **Requirement 正文长度硬限制**：从每条 `### Requirement:` 到紧随其后的首个 `#### Scenario:` 之间的全部正文行合并计数不得超过 500 字符，建议控制在 350 字符以内；复杂能力拆成多条独立原子 Requirement，将步骤、边界条件和字段示例放到 Scenario；\n\
     - **历史内容边界**：不回溯改写既有 `openspec/specs/` 中的历史超长 Requirement。"
}

/// 读取 `spec_root` 与所有业务仓的完整 `openspec/config.yaml` 与 `docs/architecture.md` 上下文（无截断，按路径去重）
fn load_repo_openspec_context_sections(
    spec_root: Option<&Path>,
    business_repos: &[(String, PathBuf)],
) -> Vec<String> {
    let mut candidates: Vec<(String, PathBuf)> = Vec::new();
    if let Some(root) = spec_root {
        candidates.push(("规范根仓".to_string(), root.to_path_buf()));
    }
    for (name, path) in business_repos {
        candidates.push((name.clone(), path.clone()));
    }

    let mut seen_roots: Vec<PathBuf> = Vec::new();
    let mut blocks: Vec<String> = Vec::new();
    for (label, root) in candidates {
        if seen_roots.iter().any(|seen| same_dir_path(seen, &root)) {
            continue;
        }
        seen_roots.push(root.clone());

        let cfg_path = root.join("openspec").join("config.yaml");
        if let Ok(raw) = fs::read_to_string(&cfg_path)
            && !raw.trim().is_empty()
        {
            blocks.push(format!(
                "### `{label}` · `openspec/config.yaml`（完整内容）\n\n```yaml\n{}\n```",
                raw.trim()
            ));
        }

        let arch_path = root.join("docs").join("architecture.md");
        if let Ok(raw) = fs::read_to_string(&arch_path)
            && !raw.trim().is_empty()
        {
            blocks.push(format!(
                "### `{label}` · `docs/architecture.md`（完整内容）\n\n```markdown\n{}\n```",
                raw.trim()
            ));
        }
    }

    if blocks.is_empty() {
        return Vec::new();
    }

    let mut out = vec![
        "\n## 仓库规范与架构上下文（项目规范优先级高于 Arbiter 内置通用默认模板）\n\n\
         > **优先级声明**：目标仓库自身的 `openspec/config.yaml`（含末尾 `rules:`）与 `docs/architecture.md` 优先级高于 Arbiter 内置通用默认模板；若存在冲突或更细化约定，严格以仓库自身规范为准。"
            .to_string(),
    ];
    out.extend(blocks);
    out
}

fn openspec_proposal_skeleton_section() -> &'static str {
    "\n## `proposal.md` 标准骨架与条件化 Mermaid 规范（若仓库规范另有约定以仓库规范优先）\n\
     - **零私有头入侵**：首行直接输出 `# 需求标题`（H1 为简洁中文标题），**严禁写入 `arbiter:proposal-version` 私有 HTML 注释头或私有版本与变更记录块**；若为外部规范仓原生 `proposal.md` 则尊重其既有格式；\n\
     - **需求与实现分离**：聚焦业务规则与验收标准，禁止在 `proposal.md` 中编写具体代码类名、表结构 DDL 或技术实现细节；\n\
     - **标准章节顺序**：\n\
       1. `# 需求标题` + 可选元信息表（需求负责人 / 提案日期 / 关联单号）；\n\
       2. `## Why`（背景与业务痛点）；\n\
       3. `## What Changes`（按模块描述业务规则，按需附条件化 Mermaid 图表）：\n\
          - 存在多步业务分支或流转时，附业务流程图 `flowchart TD`；\n\
          - 存在状态枚举流转时，附状态流转图 `stateDiagram-v2` + 状态说明表；\n\
          - 若为纯配置/纯字段增删类需求，显式注明「不涉及流程/状态流转」；\n\
          - 含图片或文件附件时遵循图文引用规范；\n\
       4. `## Capabilities`（固定分 `### New Capabilities` 与 `### Modified Capabilities`，严格匹配 OpenSpec 校验契约）；\n\
       5. `## 验收标准`（固定 Markdown 表：`| # | 场景 | 前置条件 | 预期结果 |`）；\n\
       6. `## Impact`（影响范围 / 历史数据处理 / Non-Goals / 待确认问题表）。"
}

fn openspec_proposal_mode_section(is_amend: bool) -> &'static str {
    if is_amend {
        "\n## 后续需求修订 · 终态整体融合（Single Cohesive PRD）\n\n\
         - 读取既有 `proposal.md`，以拍板确认后的需求为唯一终态真相源，将变更融入连续的业务章节；原地改写或删除已经失效的旧条款，保留仍然有效的要求。\n\
         - 全文只保留一个 `# 需求标题` 和一张统一、完整的 `## 验收标准` 表，业务规则、能力列表与验收场景相互一致。\n\
         - 正文、标题、能力列表与验收标准严禁出现版本补丁标签（如 `[v4]`、`v5 新增`）或内部探索代号。\n\
         - 文末必须保留唯一的 `## 变更记录` 表（`| 版本 | 日期 | 变更说明 |`）。如无该表，创建一张。保留已有历史行并追加本轮修订，所有版本演进历史均归入此表。"
    } else {
        "\n## 首次立项定稿 · 单一连贯终态提案（Single Cohesive PRD）\n\n\
         - 将已确认的立项目标、业务规则与验收标准按业务域组织成单一连贯的终态提案；展开已有草稿时逐节完善并整合正文，使全文只保留一个 `# 需求标题` 与一张统一 `## 验收标准` 表。\n\
         - 正文、标题、能力列表与验收标准严禁残留版本补丁标签（如 `[v1]`、`v2 新增`）或内部探索代号。\n\
         - 首稿可在文末用唯一一张 `## 变更记录` 表（`| 版本 | 日期 | 变更说明 |`）记录首次定稿。"
    }
}

fn openspec_design_skeleton_section() -> &'static str {
    "\n## `design.md` 固定 6 章骨架与 Mermaid 图表规范（若仓库规范另有约定以仓库规范优先）\n\
     1. `## 1. 背景与约束`：先阅读仓内 `docs/architecture.md`（若存在）与 `openspec/config.yaml`，明确声明本方案与既有架构的一致性或冲突点；\n\
     2. `## 2. 目标与非目标`：清晰界定技术目标与 Non-Goals；\n\
     3. `## 3. 核心流程与架构图`（进入设计决策前**必含**）：\n\
        - 业务/处理流程图 `flowchart TD`；\n\
        - 系统时序图 `sequenceDiagram`（覆盖正常、异常与异步消费链路）；\n\
        - 涉及状态变更时必附 `stateDiagram-v2`；\n\
     4. `## 4. 关键设计决策`：按需包含完整 DDL + `erDiagram`、接口字段定义表（`字段名 | 类型 | 必填 | 默认值 | 说明`）、查询 WHERE/排序伪代码、外部对接字段映射表 + 示例 JSON、缓存/MQ 契约；不涉及的子项明确写「无」；\n\
     5. `## 5. 边界条件与风险降级`：空值 / 0 值 / 特殊状态、存量兼容与回滚策略；\n\
     6. `## 6. 待确认问题`：无待确认问题则省略本章。"
}

fn openspec_overall_design_skeleton_section() -> &'static str {
    "\n## 多仓共享 `overall-design.md` 固定 5 章骨架（严禁简单拼凑各子仓内容）\n\
     1. `## 1. 系统边界与各子仓职责划分矩阵`\n\
     2. `## 2. 跨仓调用时序图与完整数据流`（必含 Mermaid `sequenceDiagram`）\n\
     3. `## 3. 跨仓协议对齐索引`（列出每个涉及仓 `specs/` 契约链接）\n\
     4. `## 4. 分布式事务、状态机对齐、错误码与降级兜底策略`\n\
     5. `## 5. 跨仓上线依赖顺序与灰度回滚方案`"
}

fn openspec_tasks_format_rules_section() -> &'static str {
    "\n## `tasks.md` 任务格式与验证绑定规范（必须遵守）\n\
     - 每条 `- [ ]` 任务必须写清：**「动词 + 对象 + 涉及文件路径/模块 + 关联 `design.md` 章节 + 完成验证方式（编译命令/静态校验/可观察行为）」**；**严禁拆出单元测试任务或将执行测试方法写入验证条件**（未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试）；\n\
     - **验证句段仅限可机检命令**：非 `[人工验收]` 开发/修复任务的「验证：」句段仅允许列出可机器执行检查命令（如 `cargo check`、`cargo test`、`--self-check`、CLI 校验等），**严禁**将人工验收步骤、桌面 UI 交互、人工截图检查混入开发/修复任务前提条件或「验证：」句段；\n\
     - **人工验收独立收口**：所有 `[人工验收]` 任务统一收口至文末独立稳态分组 `## 人工验收`，按核心业务域收敛总条目数（单模块 1 条、多模块大变更 3~5 条），**严禁**散落在开发/修复任务分组、按轮次追加或新建轮次分组；后续多轮修订须原地更新对应未开始条目（不得逐轮新增重复验收项）；仅允许在增量重算与按需整编中，按写前联查逐仓逐键核对 `arbiter-ctl spec status` 运行态为 `Todo`、磁盘未勾选（`[ ]`）且 `arbiter-ctl spec bug list`/`depends_on` 联查无外部任务依赖或缺陷引用的分散 `[人工验收]` 任务合法合并收敛至 `## 人工验收`，任一运行态非 `Todo`、磁盘缺失/已勾选/条目缺失或联查缺失/冲突一律保留（fail-closed），不得仅凭磁盘 `[ ]` 判断（`Doing`/`Review` 也可是 `[ ]`）；\n\
     - **前置阻塞分组**：数据库 DDL 与跨仓接口契约必须独立作为第一组（如 `## 1. DDL 与跨仓接口契约`）并阻塞后续依赖实现组；\n\
     - 按依赖分层分组，**组间串行、组内按文件边界可并行**；区分本仓代码开发任务与外部联调/人工验收任务。"
}

/// OpenSpec 多轮演进终态融合与防碎片统一规则（供各规划/修订/整编派发模板复用）
pub fn openspec_cohesive_doc_rules_section() -> &'static str {
    "\n## 规范多轮演进终态融合规则（Single Cohesive Spec，必须严格遵守）\n\
     - **`proposal.md`**：始终按业务域组织单一连贯终态提案，版本演进历史唯一收口至文末 `## 变更记录` 表格；严禁在标题、正文、能力列表或 `## 验收标准` 残留 `[v4]`、`v5 新增` 等版本补丁标签；\n\
     - **`design.md` / `overall-design.md`**：变更或缺陷修订必须原地融入所属系统子域章节及主 Mermaid 图表（`flowchart TD` / `sequenceDiagram` / `stateDiagram-v2` / `erDiagram`），并同步更新或删除失效旧描述；严禁仅在文档末尾追加补丁段落，严禁堆叠补丁小节或带 `（#N）`、`（BUG-N）` 编号的碎片段落；\n\
     - **`specs/`**：按能力域合并同类新增/修订条款，能力更名使用 `## RENAMED Requirements`，严禁按修订轮次堆叠碎片条款；\n\
     - **`tasks.md`**：按稳态功能模块维护分组，**不再强制仅在文末追加新分组**，新增任务优先通过 `arbiter-ctl spec add \"<任务>\" --group \"<已有模块分组完整标题>\"`（去掉 Markdown 标题标记，保留原编号与标题，如 `## 3. 登录` 传 `--group \"3. 登录\"`）归入既有模块分组组尾（仅新增独立子系统或全新模块时才新建稳态分组）；所有 `[人工验收]` 任务统一收口至文末独立稳态分组 `## 人工验收`，按核心业务域收敛为少量稳态条目（单模块 1 条、多模块大变更 3~5 条），**严禁**散落在开发分组、按轮次追加或新建轮次分组，后续多轮修订须原地更新对应未开始条目；直接编辑落盘前必须重读最新 `tasks.md`，严禁重排已有非人工任务编号或改动其任务键值、严禁抹除任何 `[x]`、严禁移动/改写 `Doing`/`Review` 在途任务所属分组与标题；**仅允许在增量重算与按需整编中，按写前联查逐仓逐键核对 `arbiter-ctl spec status` 运行态为 `Todo`、磁盘未勾选（`[ ]`）且 `arbiter-ctl spec bug list`/`depends_on` 联查无外部任务依赖或缺陷引用的分散 `[人工验收]` 任务，才可合法合并收敛至文末 `## 人工验收`**（按核心业务域 1 或 3~5 条；任一运行态非 `Todo`、磁盘缺失/已勾选/条目缺失或联查缺失/冲突一律保留（fail-closed），不得仅凭磁盘 `[ ]` 判断（`Doing`/`Review` 也可是 `[ ]`）），其他既有非人工任务键/标题、全部 `[x]` 与在途任务分组标题继续严格保护；\n\
     - **`test-plan.md`**：按三层精简端到端骨架组织并原位并入终态用例（`## 一、必测核心主路径（Smoke）`、`## 二、按域精简专项回归` 与文末唯一无死编号 `## Bug 回归用例（测试反馈）` 四列表格），严禁堆砌源码行号或内部符号，严禁生成失效旧→新编号对照表。"
}

/// `test-plan.md` 三层精简端到端骨架与 Bug 回归表格规范（供各规划/修订/整编派发模板复用）
pub fn openspec_test_plan_skeleton_section() -> &'static str {
    "\n## `test-plan.md` 三层精简端到端骨架与 Bug 回归去重规范（若仓库规范另有约定以仓库规范优先）\n\
     - **适用范围边界**：本骨架仅在当前阶段允许创建或更新 `test-plan.md` 时作为结构约束，不扩大当前阶段可写范围；\n\
     - **场景范围红线**：仅面向端到端用户可感知闭环与高风险边界（覆盖主流程、异常边界、幂等并发与存量回归），**严禁写入新增或执行单元测试要求**（未明确要求时不新增测试类、不执行测试方法）；\n\
     - **三层精简骨架**：\n\
       1. `## 一、必测核心主路径（Smoke）`：1~3 条端到端用户可感知闭环核心主路径；\n\
       2. `## 二、按域精简专项回归`：按功能域聚合 8~15 条端到端用例，多轮增量须原地覆盖淘汰旧步骤，**严禁**堆砌源码行号、内部函数/字段名或单元测试可覆盖实现细节；\n\
       3. 文末唯一无编号 `## Bug 回归用例（测试反馈）`：固定四列表格（`| 用例编号 | 场景 | 复现与操作步骤 | 预期结果 |`），按 `TC-BUG-N` 幂等原地替换去重（同一 `TC-BUG-N` 仅允许保留一行），不生成失效旧→新编号对照表。"
}

/// 落盘修改 `tasks.md` 前的 fail-closed 联查守卫与合法人工验收合并边界（增量/缺陷修订/整编复用）
fn openspec_tasks_prewrite_guard_section() -> &'static str {
    "\n## `tasks.md` 写前联查守卫与合法合并边界（fail-closed，必须严格遵守）\n\
     - **写前联查与二次读盘**：落盘修改 `tasks.md` 前必须先串联执行 `arbiter-ctl spec status` 与 `arbiter-ctl spec bug list`，并二次读取最新磁盘 `tasks.md`；\n\
     - **fail-closed 保真**：任一来源不可达或未核验条目一律按保留处理，禁止凭空删改；若活跃变更已切换立即中止写入；若新增 `Doing`/`Review` 在途任务立即跳过 `tasks.md` 重排（仅整编其他文档）并显性汇报；新增任务键、依赖、缺陷引用或新勾选 `[x]` 必须以最新磁盘为准合并保真，绝不按派发期旧快照覆写；\n\
     - **保护清单**：严格保护全部既有非人工任务键与标题、全部 `[x]` 完成态、`Doing`/`Review` 在途任务所属分组与标题，以及被其他任务 `depends_on` 或缺陷 `related_task`/`fix_task_key` 引用的条目；\n\
     - **按键稳定性**：按单仓 `parse_tasks_markdown_str` 规则保持非人工 `task_key` 稳定，同 `base_key`（`~2`/`~3`）不得因合并前序人工条目而塌缩为裸键或改变相对顺序；若冲突则放弃该合并/移动或跳过 `tasks.md` 重排并显式汇报；\n\
     - **合法合并例外（运行态 Todo 口径，fail-closed）**：仅允许在增量重算与按需整编中，按写前联查逐仓逐键核对 `arbiter-ctl spec status` 运行态为 `Todo`、磁盘未勾选（`[ ]`）且 `arbiter-ctl spec bug list`/`depends_on` 联查无外部任务依赖或缺陷引用的分散 `[人工验收]` 任务，才可合并收敛至文末 `## 人工验收`（按核心业务域 1 或 3~5 条）；任一运行态非 `Todo`、磁盘缺失/已勾选/条目缺失或联查缺失/冲突一律保留（fail-closed），不得仅凭磁盘 `[ ]` 判断（`Doing`/`Review` 也可是 `[ ]`）；其余既有非人工任务键/标题与既有条目继续严格保护；\n\
     - **归组引导**：新增任务优先通过 `arbiter-ctl spec add \"<任务>\" --group \"<已有模块分组完整标题>\"` 归入既有模块分组组尾（仅新模块新建稳态分组）。"
}

/// 支持多仓 + SpecHub 分层约束的 OpenSpec 阶段指令生成
pub fn prepare_openspec_stage_dispatch_ex(
    spec_root: &Path,
    change: &str,
    stage: &str,
    prompt_dir: &Path,
    user_brief: Option<&str>,
    business_repos: &[(String, PathBuf)],
    change_id: Option<&str>,
) -> Result<(PathBuf, String)> {
    prepare_openspec_stage_dispatch_ex_with_scope(
        spec_root,
        change,
        stage,
        prompt_dir,
        user_brief,
        business_repos,
        change_id,
        None,
    )
}

/// 支持多仓 + SpecHub 分层约束与候选仓范围透传的 OpenSpec 阶段指令生成
#[allow(clippy::too_many_arguments)]
pub fn prepare_openspec_stage_dispatch_ex_with_scope(
    spec_root: &Path,
    change: &str,
    stage: &str,
    prompt_dir: &Path,
    user_brief: Option<&str>,
    business_repos: &[(String, PathBuf)],
    change_id: Option<&str>,
    scope_ctx: Option<&RepoScopeDispatchContext>,
) -> Result<(PathBuf, String)> {
    fs::create_dir_all(prompt_dir)?;
    let change_dir = spec_root.join("openspec").join("changes").join(change);
    let prompt_path = prompt_dir.join(format!("step-{change}-{stage}.md"));

    let mut md_sections = vec![
        format!("# OpenSpec 阶段指令 · {change} / {stage}\n"),
        openspec_rule_priority_header().to_string(),
    ];
    md_sections.push(format!("- 规范根目录 (SpecHub): `{}`", spec_root.display()));
    md_sections.push(format!("- 总仓变更目录: `{}`", change_dir.display()));
    if let Some(cid) = change_id.map(str::trim).filter(|s| !s.is_empty()) {
        md_sections.push(format!("- 需求单号: `{cid}`"));
    }
    if let Some(brief) = user_brief.map(str::trim).filter(|s| !s.is_empty()) {
        md_sections.push(format!("\n## 用户需求描述\n\n{brief}"));
    }

    let mut json_loaded = false;
    if resolve_executable_in_env("openspec").is_some()
        && let Ok(out) = run_openspec_cmd(
            spec_root,
            &["instructions", stage, "--change", change, "--json"],
        )
        && out.status.success()
        && let Ok(val) = serde_json::from_slice::<Value>(&out.stdout)
    {
        json_loaded = true;
        if let Some(out_path) = val.get("outputPath").and_then(|v| v.as_str()) {
            md_sections.push(format!("\n## 默认模板输出文件名\n\n`{out_path}`"));
        }
        if let Some(deps) = val.get("dependencies").and_then(|v| v.as_array())
            && !deps.is_empty()
        {
            md_sections.push("\n## 前置依赖工件".to_string());
            for d in deps {
                let id = d.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let skipped = d.get("skipped").and_then(|v| v.as_bool()).unwrap_or(false);
                let path = d.get("path").and_then(|v| v.as_str()).unwrap_or("");
                if skipped {
                    md_sections.push(format!("- `{id}`: 已跳过 (skip_specs)"));
                } else {
                    md_sections.push(format!("- `{id}`: `{}`", change_dir.join(path).display()));
                }
            }
        }
        if let Some(ctx) = val.get("context").and_then(|v| v.as_str())
            && !ctx.trim().is_empty()
        {
            md_sections.push(format!("\n## 项目上下文 (config.yaml)\n\n{}", ctx.trim()));
        }
        if let Some(rules) = val.get("rules").and_then(|v| v.as_array())
            && !rules.is_empty()
        {
            md_sections.push("\n## 规则约束".to_string());
            for r in rules {
                if let Some(s) = r.as_str() {
                    md_sections.push(format!("- {s}"));
                }
            }
        }
        if let Some(inst) = val.get("instruction").and_then(|v| v.as_str())
            && !inst.trim().is_empty()
        {
            md_sections.push(format!("\n## OpenSpec 官方指令\n\n{}", inst.trim()));
        }
        if let Some(tpl) = val.get("template").and_then(|v| v.as_str())
            && !tpl.trim().is_empty()
        {
            md_sections.push(format!("\n## 模板\n\n```markdown\n{}\n```", tpl.trim()));
        }
    }

    let is_planning_stage = matches!(
        stage,
        "overall-design" | "design" | "specs" | "tasks" | "test-plan"
    );
    let is_subrepo_stage = !business_repos.is_empty()
        && matches!(
            stage,
            "overall-design" | "design" | "tasks" | "specs" | "test-plan"
        );
    let is_external_spec_root_here = is_external_spec_root(spec_root, business_repos);
    let allow_multi_overall_design =
        is_subrepo_stage && business_repos.len() >= 2 && stage == "overall-design";
    let allow_spec_hub_overall_design = allow_multi_overall_design && is_external_spec_root_here;
    let multi_overall_target = multi_repo_overall_design_target(
        spec_root,
        business_repos,
        None,
        change,
        change_id,
    );
    let is_zero_biz_worktree_planning =
        is_planning_stage && business_repos.is_empty() && scope_ctx.is_some();

    if !json_loaded {
        let fallback_instructions = if is_subrepo_stage {
            let mut lines = if allow_spec_hub_overall_design {
                vec![format!(
                    "[OpenSpec 多有效业务仓全局方案编写 · Change: {change} · Artifact: {stage}]\n\
                     {}\n\
                     当前存在多个有效业务仓，跨仓共享全局方案 `overall-design.md` 统一落盘至外部规范总仓（SpecHub）变更目录；外部 SpecHub `proposal.md` 严格只读锁定，**严禁修改、重写或覆盖外部 SpecHub `proposal.md`**。请按下列目标落盘：",
                    openspec_rule_priority_header().trim_end()
                )]
            } else {
                vec![format!(
                    "[OpenSpec 子仓工件编写 · Change: {change} · Artifact: {stage}]\n\
                     {}\n\
                     当前为业务子仓规划阶段，**严禁将方案或任务工件写入外部需求总仓（SpecHub）**，请按下列有效业务仓变更目录落盘：",
                    openspec_rule_priority_header().trim_end()
                )]
            };
            if stage == "overall-design" {
                if business_repos.len() >= 2 {
                    let target = multi_overall_target.clone();
                    let owner = if allow_spec_hub_overall_design {
                        format!("外部规范总仓 (SpecHub `{}`)", spec_root.display())
                    } else if let Some((pname, _)) = business_repos.first() {
                        format!("主仓 `{pname}`")
                    } else {
                        "SpecHub".to_string()
                    };
                    lines.push(format!(
                        "- {owner} 多仓共享全局方案目标路径: `{}`",
                        target.display()
                    ));
                    if allow_spec_hub_overall_design
                        && let Some(clause) = external_spec_hub_proposal_readonly_clause(
                            spec_root,
                            business_repos,
                            change,
                        )
                    {
                        lines.push(clause);
                    }
                } else if let Some((pname, ppath)) = business_repos.first() {
                    let design_target =
                        resolve_subrepo_change_dir(ppath, change, change_id).join("design.md");
                    lines.push(format!(
                        "- 当前仅涉及单个有效业务仓，**严禁生成 `overall-design.md`**，以本仓 `design.md` 为准；请直接在 `{pname}` 完善 `{}`。",
                        design_target.display()
                    ));
                }
            } else {
                for (repo_name, repo_path) in business_repos {
                    let sub_dir = resolve_subrepo_change_dir(repo_path, change, change_id);
                    let target = match stage {
                        "design" => sub_dir.join("design.md").display().to_string(),
                        "tasks" => sub_dir.join("tasks.md").display().to_string(),
                        "test-plan" => sub_dir.join("test-plan.md").display().to_string(),
                        "specs" => format!("{}/", sub_dir.join("specs").display()),
                        _ => sub_dir.display().to_string(),
                    };
                    lines.push(format!("- `{repo_name}` → `{target}`"));
                }
            }
            lines.join("\n")
        } else if is_zero_biz_worktree_planning {
            format!(
                "[OpenSpec 0 业务仓规划探索 · Change: {change} · Artifact: {stage}]\n\
                 {}\n\
                 当前 Worktree 尚未挂载任何有效业务子仓：**请先只读探索候选业务仓并挂载需改造业务仓（`arbiter-ctl repo add <repo>` 或 `arbiter-ctl repo suggest <repo> --kind missing --pause`），待业务仓就绪后再于对应业务仓变更目录下落盘 `{stage}` 工件；严禁回退写入外部需求总仓（SpecHub）**。",
                openspec_rule_priority_header().trim_end()
            )
        } else {
            fetch_openspec_instructions(spec_root, change, stage)
        };
        md_sections.push(format!("\n## 阶段说明\n\n{fallback_instructions}"));
    }

    md_sections.extend(load_repo_openspec_context_sections(
        Some(spec_root),
        business_repos,
    ));
    if is_planning_stage && let Some(ctx) = scope_ctx {
        let audit_target = (business_repos.len() >= 2).then(|| {
            (
                multi_overall_target.clone(),
                is_external_spec_root_here,
            )
        });
        md_sections.push(openspec_repo_scope_audit_section_for_target(
            ctx,
            audit_target.as_ref().map(|(p, ext)| (p.as_path(), *ext)),
        ));
    }
    match stage {
        "proposal" => {
            let proposal_path = change_dir.join("proposal.md");
            let is_amend = match fs::read_to_string(&proposal_path) {
                Ok(proposal) => !proposal.trim().is_empty(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("读取需求提案失败: {}", proposal_path.display()));
                }
            };
            md_sections.push(openspec_proposal_skeleton_section().to_string());
            md_sections.push(openspec_proposal_mode_section(is_amend).to_string());
        }
        "overall-design" => {
            if business_repos.len() >= 2 {
                md_sections.push(openspec_overall_design_skeleton_section().to_string());
            } else {
                md_sections.push(
                    "\n## 单仓全局方案禁令\n- **当前仅涉及单个有效业务仓（或有效需改造业务仓不足 2 个）：严禁生成 `overall-design.md`**，以本仓 `design.md` 为准，请将全部技术方案写入本仓 `design.md`。"
                        .to_string(),
                );
            }
        }
        "design" => md_sections.push(openspec_design_skeleton_section().to_string()),
        "tasks" => md_sections.push(openspec_tasks_format_rules_section().to_string()),
        _ => {}
    }
    let mut sub_target_hints = Vec::new();
    if is_subrepo_stage {
        md_sections.push("\n## 多仓 OpenSpec 分层约束（必须遵守）".to_string());
        if allow_spec_hub_overall_design {
            md_sections.push(format!(
                "- **需求总仓（`{}`）存放总需求提案 `proposal.md` 与多有效业务仓跨仓共享全局方案 `overall-design.md`**；**严禁为绕过校验向总仓 `.openspec.yaml` 补写 `skip_specs: true`**；",
                change_dir.display()
            ));
            md_sections.push(
                "- **跨仓共享全局技术方案 `overall-design.md` 统一落盘至外部 SpecHub 变更目录**；严禁将各业务子仓的 `design.md`、`specs/`、`tasks.md`、`test-plan.md`、`changes.sql` 或 `config-changes.*` 写入需求总仓。\n\
                 - 若某已挂载仓被判定为 `--kind redundant`，严禁在其目录生成任何规划文档，保留仓文档严禁提及该冗余仓改造或“需卸载/移除 Worktree”；仅当扣除冗余仓后有效需改造业务仓数 `>= 2` 时才允许生成共享 `overall-design.md`（双份并存时仅以 SpecHub 版本为准，旧主仓副本仅在 SpecHub 缺失时只读兜底）。"
                    .to_string(),
            );
            if let Some(clause) =
                external_spec_hub_proposal_readonly_clause(spec_root, business_repos, change)
            {
                md_sections.push(clause);
            }
        } else {
            md_sections.push(format!(
                "- **需求总仓（`{}`）仅用于存放总需求提案 `proposal.md`**；**严禁为绕过校验向总仓 `.openspec.yaml` 补写 `skip_specs: true`**；",
                change_dir.display()
            ));
            md_sections.push(
                "- **严禁将各业务子仓的 `overall-design.md`、`design.md`、`specs/`、`tasks.md` 或 `test-plan.md` 写入需求总仓！**\n\
                 - 若某已挂载仓被判定为 `--kind redundant`，严禁在其目录生成任何规划文档，保留仓文档严禁提及该冗余仓改造或“需卸载/移除 Worktree”；仅当扣除冗余仓后有效需改造业务仓数 `>= 2` 时才允许生成 `overall-design.md`。"
                    .to_string(),
            );
        }
        if stage == "overall-design" {
            if business_repos.len() >= 2 {
                let target = multi_overall_target.display().to_string();
                if allow_spec_hub_overall_design {
                    md_sections.push(format!(
                        "- 仅当有效需改造业务仓数 `>= 2` 时，请在外部规范总仓 (SpecHub `{}`) 变更目录产出真正的跨仓端到端全局技术方案（非简单拼凑各子仓内容）：`{target}`",
                        spec_root.display()
                    ));
                    sub_target_hints.push(format!("- 全局方案 [SpecHub]: `{target}`"));
                } else if let Some((pname, _)) = business_repos.first() {
                    md_sections.push(format!(
                        "- 仅当有效需改造业务仓数 `>= 2` 时，请在选定主仓 `{pname}` 产出真正的跨仓端到端全局技术方案（非简单拼凑各子仓内容）：`{target}`"
                    ));
                    sub_target_hints.push(format!("- `{pname}` [主仓]: `{target}`"));
                }
            } else if let Some((pname, ppath)) = business_repos.first() {
                let design_target = resolve_subrepo_change_dir(ppath, change, change_id)
                    .join("design.md")
                    .display()
                    .to_string();
                md_sections.push(format!(
                    "- **单业务仓模式严禁生成 `overall-design.md`**：以本仓 `design.md` 为准，请直接完善 `{pname}` 的 `{design_target}`。"
                ));
                sub_target_hints.push(format!("- `{pname}` (请写 `design.md`，勿生成 `overall-design.md`): `{design_target}`"));
            }
        } else {
            md_sections.push("- 请根据实际改动范围，在各自涉及的业务子仓变更目录下产出对应文件（若目录不存在请先创建 `openspec/changes/<sub-slug>/`）：".to_string());
            for (repo_name, repo_path) in business_repos {
                let sub_dir = resolve_subrepo_change_dir(repo_path, change, change_id);
                let target = match stage {
                    "design" => sub_dir.join("design.md").display().to_string(),
                    "tasks" => sub_dir.join("tasks.md").display().to_string(),
                    "test-plan" => sub_dir.join("test-plan.md").display().to_string(),
                    "specs" => format!("{}/", sub_dir.join("specs").display()),
                    _ => sub_dir.display().to_string(),
                };
                md_sections.push(format!("  - `{repo_name}` → `{target}`"));
                sub_target_hints.push(format!("- `{repo_name}`: `{target}`"));
            }
        }
    } else if is_zero_biz_worktree_planning {
        md_sections.push("\n## 0 业务仓探索模式约束（必须遵守）".to_string());
        md_sections.push(format!(
            "- **需求总仓（`{}`）仅用于存放总需求提案 `proposal.md`**：**严禁回退将 `{stage}` 或任何方案/任务文件写入需求总仓，也严禁向总仓 `.openspec.yaml` 写入 `skip_specs: true`！**",
            change_dir.display()
        ));
        md_sections.push(
            "- 请先根据上方候选仓清单并行只读探索（未挂载仓天然按绝对路径只读可读，严禁建 symlink）：自动补充模式仅对需改造业务仓使用 `arbiter-ctl repo add <repo>` 挂载（同步 `--kind auto-mounted`）后在对应业务子仓产出工件（仅 1 仓严禁生成 `overall-design.md`）；手动确认模式仅对需改造仓使用 `arbiter-ctl repo suggest <repo> --kind missing --pause` 上报并暂停等待用户确认。"
                .to_string(),
        );
    } else if !business_repos.is_empty() && stage == "proposal" {
        md_sections.push("\n## 多仓分工提示".to_string());
        let overall_target_desc = if is_external_spec_root_here {
            "外部规范总仓（SpecHub）变更目录"
        } else {
            "选定主业务仓变更目录（无外部 SpecHub 时回退主业务仓兜底）"
        };
        md_sections.push(format!(
            "- 本阶段仅在需求总仓撰写总需求提案 `proposal.md`；后续仅当有效需改造业务仓数 `>= 2` 时才在{overall_target_desc}生成跨仓共享 `overall-design.md`（单仓严禁生成），各子仓 `design.md`、`tasks.md`、`test-plan.md` 与涉及仓的协议 `specs/` 均落在各自业务子仓目录下。"
        ));
    }

    md_sections.push(openspec_cohesive_doc_rules_section().to_string());
    md_sections.push(openspec_test_plan_skeleton_section().to_string());
    md_sections.push(openspec_chinese_doc_constraints_section().to_string());

    fs::write(&prompt_path, md_sections.join("\n"))?;

    let short_msg = if is_subrepo_stage {
        if allow_spec_hub_overall_design {
            format!(
                "[Spec 阶段任务 · Change: {change} · Stage: {stage}]\n\
                 请阅读完整阶段指令 `{}`，多有效业务仓的跨仓共享全局方案 `overall-design.md` 统一落盘至外部 SpecHub 变更目录（外部 SpecHub `proposal.md` 严格只读，各业务子仓 `design.md`/`specs/`/`tasks.md`/`test-plan.md` 仍落盘各自子仓）：\n{}\n\
                 完成后请执行 `arbiter-ctl spec validate`、`arbiter-ctl spec status` 确认看板同步并汇报摘要。",
                prompt_path.display(),
                sub_target_hints.join("\n")
            )
        } else {
            format!(
                "[Spec 阶段任务 · Change: {change} · Stage: {stage}]\n\
                 请阅读完整阶段指令 `{}`，在**各自涉及的业务子仓目录**下产出 `{stage}` 工件（严禁写入需求总仓 `{}`）：\n{}\n\
                 完成后请执行 `arbiter-ctl spec validate`、`arbiter-ctl spec status` 确认看板同步并汇报摘要。",
                prompt_path.display(),
                change_dir.display(),
                sub_target_hints.join("\n")
            )
        }
    } else if is_zero_biz_worktree_planning {
        format!(
            "[Spec 阶段探索 · Change: {change} · Stage: {stage}]\n\
             当前 Worktree 尚未挂载业务子仓，请阅读 `{}` 并先探索候选仓（严禁回退写入需求总仓 `{}`）。",
            prompt_path.display(),
            change_dir.display()
        )
    } else {
        format!(
            "[Spec 阶段任务 · Change: {change} · Stage: {stage}]\n\
             请阅读完整阶段指令 `{}` 并在 `{}` 下产出或完善 `{stage}` 工件。\n\
             完成后请执行 `arbiter-ctl spec validate` 自检并汇报摘要。",
            prompt_path.display(),
            change_dir.display()
        )
    };
    Ok((prompt_path, short_msg))
}

/// 落盘单条任务的完整上下文，并构造不刷屏的短终端指令
/// 生成单任务派发指令（默认按是否存在 `reviewer` 判定外部互审模式；显式开关请使用 `_ex`）
pub fn prepare_openspec_task_dispatch(
    spec_root: Option<&Path>,
    change: Option<&str>,
    task_key: &str,
    group: &str,
    task_text: &str,
    reviewer: Option<&str>,
    prompt_dir: &Path,
) -> Result<(PathBuf, String)> {
    prepare_openspec_task_dispatch_ex(
        spec_root,
        change,
        task_key,
        group,
        task_text,
        reviewer,
        prompt_dir,
        reviewer.is_some(),
    )
}

/// 生成单任务派发指令（支持显式区分严格外部互审与极速直通模式）
#[allow(clippy::too_many_arguments)]
pub fn prepare_openspec_task_dispatch_ex(
    spec_root: Option<&Path>,
    change: Option<&str>,
    task_key: &str,
    group: &str,
    task_text: &str,
    reviewer: Option<&str>,
    prompt_dir: &Path,
    has_external_reviewer: bool,
) -> Result<(PathBuf, String)> {
    fs::create_dir_all(prompt_dir)?;
    let safe_key: String = task_key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .take(32)
        .collect();
    let prompt_path = prompt_dir.join(format!("task-{safe_key}.md"));

    let mut md = format!(
        "# 任务实施指南 · #{task_key}\n\n{}\n",
        openspec_rule_priority_header()
    );
    if !group.trim().is_empty() {
        md.push_str(&format!("- 所属分组: {group}\n"));
    }
    md.push_str(&format!("- 任务内容: {task_text}\n"));
    if let (Some(root), Some(chg)) = (spec_root, change) {
        let change_dir = root.join("openspec").join("changes").join(chg);
        md.push_str(&format!("- OpenSpec Change: `{chg}`\n"));
        md.push_str(&format!("- 规范目录: `{}`\n", change_dir.display()));
        md.push_str("  请先阅读 `proposal.md`、`specs/**/*.md`、`design.md` 与 `tasks.md`。\n");
    }
    if has_external_reviewer && let Some(rev) = reviewer.filter(|r| !r.is_empty()) {
        md.push_str(&format!("- 审查责任人: @{rev}\n"));
    }
    let done_cmd = if has_external_reviewer {
        format!("`arbiter-ctl spec submit {task_key} \"改动与校验摘要\"`")
    } else {
        format!(
            "`arbiter-ctl spec done {task_key} \"改动与校验摘要\"`（`arbiter-ctl spec submit {task_key} \"改动与校验摘要\"` 在极速模式下同样直通完成）"
        )
    };
    md.push_str(&format!(
        "\n## 完成后回传\n\
         完成实现后执行编译与静态校验（未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试），再执行：\n\
         {done_cmd}\n"
    ));
    let manual_ignore_clause = openspec_dev_ignore_manual_items_clause(has_external_reviewer);
    md.push_str("\n## 人工项忽略约定\n");
    md.push_str(manual_ignore_clause);
    if has_external_reviewer {
        md.push_str(CODE_REVIEW_SCOPE_GUARD);
    }
    let is_bug_task = task_text.trim_start().starts_with("[Bug]");
    if is_bug_task {
        md.push_str(&openspec_bug_fix_escalate_clause(None));
    }
    fs::write(&prompt_path, md)?;

    let spec_hint = match (spec_root, change) {
        (Some(root), Some(chg)) => format!(
            "\n参考规范目录: `{}`",
            root.join("openspec").join("changes").join(chg).display()
        ),
        _ => String::new(),
    };
    let rev_hint = if has_external_reviewer {
        reviewer
            .filter(|r| !r.is_empty())
            .map(|r| format!("（完成后移交 @{r} 审查）"))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let mut short_msg = format!(
        "[任务 #{task_key}]{rev_hint} {task_text}{spec_hint}\n\
         上下文文件: `{}`\n\
         完成后请执行编译与静态校验（未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试），再执行：{done_cmd}",
        prompt_path.display()
    );
    short_msg.push('\n');
    short_msg.push_str(manual_ignore_clause);
    if is_bug_task {
        short_msg.push_str("\n严禁偏离现有方案直接改代码；发现方案问题必须执行 `arbiter-ctl spec bug escalate <id> --reason \"原因\"`。");
    }
    Ok((prompt_path, short_msg))
}

fn collect_existing_spec_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            collect_existing_spec_files(&path, out);
        } else if kind.is_file() && path.file_name().is_some_and(|name| name == "spec.md") {
            out.push(path);
        }
    }
    out.sort();
}

/// 一次性协同产出「技术方案 + 涉及协议(specs) + 任务清单 + 自测计划」完整指令落盘（支持单仓与多仓主仓全局方案）
#[allow(clippy::too_many_arguments)]
pub fn prepare_openspec_plan_bundle_dispatch(
    spec_root: &Path,
    change: &str,
    prompt_dir: &Path,
    user_brief: Option<&str>,
    business_repos: &[(String, PathBuf)],
    ref_repos: &[(String, PathBuf)],
    primary_repo: Option<&str>,
    change_id: Option<&str>,
) -> Result<(PathBuf, String)> {
    prepare_openspec_plan_bundle_dispatch_with_scope(
        spec_root,
        change,
        prompt_dir,
        user_brief,
        business_repos,
        ref_repos,
        primary_repo,
        change_id,
        None,
    )
}

/// 一次性协同产出「技术方案 + 涉及协议(specs) + 任务清单 + 自测计划」完整指令落盘（支持候选仓与双模式范围策略透传）
#[allow(clippy::too_many_arguments)]
pub fn prepare_openspec_plan_bundle_dispatch_with_scope(
    spec_root: &Path,
    change: &str,
    prompt_dir: &Path,
    user_brief: Option<&str>,
    business_repos: &[(String, PathBuf)],
    _ref_repos: &[(String, PathBuf)],
    primary_repo: Option<&str>,
    change_id: Option<&str>,
    scope_ctx: Option<&RepoScopeDispatchContext>,
) -> Result<(PathBuf, String)> {
    fs::create_dir_all(prompt_dir)?;
    let change_dir = spec_root.join("openspec").join("changes").join(change);
    let prompt_path = prompt_dir.join(format!("plan-bundle-{change}.md"));
    let is_multi_repo = business_repos.len() >= 2;
    let is_external_spec_root_here = is_external_spec_root(spec_root, business_repos);
    let multi_overall_target = multi_repo_overall_design_target(
        spec_root,
        business_repos,
        primary_repo,
        change,
        change_id,
    );
    let is_zero_business_worktree = business_repos.is_empty() && scope_ctx.is_some();
    let can_auto_expand_to_multi = !is_multi_repo
        && business_repos.len() <= 1
        && scope_ctx.is_some_and(|ctx| {
            ctx.auto_mount_missing_repos
                && business_repos.len() + ctx.candidate_repos.len() >= 2
        });

    let mut md = vec![
        format!("# OpenSpec 一体化规划指令（探索对齐 · 方案 · 协议 · 任务 · 自测）· {change}\n"),
        openspec_rule_priority_header().to_string(),
    ];
    md.push(format!("- 规范根目录: `{}`", spec_root.display()));
    md.push(format!("- 总需求提案目录: `{}`", change_dir.display()));
    let mut existing_artifacts = Vec::new();
    let mut missing_artifacts = Vec::new();
    let artifact_roots: Vec<(String, PathBuf)> = if is_zero_business_worktree {
        Vec::new()
    } else if business_repos.is_empty() {
        vec![("需求变更目录".to_string(), change_dir.clone())]
    } else {
        business_repos
            .iter()
            .map(|(name, repo)| (name.clone(), resolve_subrepo_change_dir(repo, change, change_id)))
            .collect()
    };
    let primary_name = primary_repo
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .and_then(|name| {
            business_repos
                .iter()
                .find(|(repo_name, _)| repo_name == name)
                .map(|(repo_name, _)| repo_name.as_str())
        })
        .or_else(|| business_repos.first().map(|(name, _)| name.as_str()));
    for (repo_name, root) in artifact_roots {
        for relative in ["design.md", "tasks.md", "test-plan.md"] {
            let path = root.join(relative);
            let rendered = format!("{repo_name}: {}", path.display());
            if path.is_file() {
                existing_artifacts.push(rendered);
            } else {
                missing_artifacts.push(rendered);
            }
        }
        let mut spec_files = Vec::new();
        collect_existing_spec_files(&root.join("specs"), &mut spec_files);
        existing_artifacts.extend(
            spec_files
                .into_iter()
                .map(|path| format!("{repo_name}: {}", path.display())),
        );
    }
    if is_multi_repo {
        let legacy_fallback = primary_name
            .and_then(|name| business_repos.iter().find(|(n, _)| n == name))
            .or_else(|| business_repos.first())
            .map(|(_, repo)| {
                resolve_subrepo_change_dir(repo, change, change_id).join("overall-design.md")
            })
            .filter(|p| p.is_file());
        let existing_overall = if multi_overall_target.is_file() {
            Some(multi_overall_target.clone())
        } else if is_external_spec_root_here {
            legacy_fallback.filter(|p| !same_dir_path(p, &multi_overall_target))
        } else {
            None
        };
        let overall_artifact_label = if is_external_spec_root_here {
            "SpecHub"
        } else {
            "主业务仓"
        };
        if let Some(path) = existing_overall {
            existing_artifacts.push(format!("{overall_artifact_label}: {}", path.display()));
        } else {
            missing_artifacts.push(format!(
                "{overall_artifact_label}: {}",
                multi_overall_target.display()
            ));
        }
    }
    let is_partial_planning = !existing_artifacts.is_empty() && !missing_artifacts.is_empty();
    if !existing_artifacts.is_empty() || !missing_artifacts.is_empty() {
        let complete = missing_artifacts.is_empty();
        let mut artifact_lines = Vec::new();
        if !existing_artifacts.is_empty() {
            artifact_lines.push(format!(
                "已存在工件：\n{}",
                existing_artifacts
                    .iter()
                    .map(|path| format!("- `{path}`"))
                    .collect::<Vec<_>>()
                    .join("\n")
            ));
        }
        if !missing_artifacts.is_empty() {
            artifact_lines.push(format!(
                "仍缺失的必需工件：\n{}",
                missing_artifacts
                    .iter()
                    .map(|path| format!("- `{path}`"))
                    .collect::<Vec<_>>()
                    .join("\n")
            ));
        }
        if complete {
            md.push(format!(
                "\n## 规划工件状态与复用约束\n{}\n必需规划工件已齐备；默认保留并复用现有内容。若用户明确要求完整重写，可按该明确要求重写。协议有变更时仍须检查并生成对应 `specs/<capability>/spec.md`。",
                artifact_lines.join("\n\n")
            ));
        } else if existing_artifacts.is_empty() {
            md.push(format!(
                "\n## 规划工件状态\n{}\n生成缺失的必需工件；协议有变更时还须检查并生成对应 `specs/<capability>/spec.md`。",
                artifact_lines.join("\n\n")
            ));
        } else {
            md.push(format!(
                "\n## 规划工件状态与保护约束\n{}\n必需工件仅部分存在：保留已有工件中的合规内容，只补齐缺失工件和必要的一致性调整；不得覆盖重写已存在工件。协议有变更时还须检查并生成对应 `specs/<capability>/spec.md`。",
                artifact_lines.join("\n\n")
            ));
        }
    }
    if let Some(cid) = change_id.map(str::trim).filter(|s| !s.is_empty()) {
        md.push(format!("- 需求单号: `{cid}`"));
    }
    if let Some(brief) = user_brief.map(str::trim).filter(|s| !s.is_empty()) {
        md.push(format!("\n## 补充需求描述\n\n{brief}"));
    }
    md.extend(load_repo_openspec_context_sections(
        Some(spec_root),
        business_repos,
    ));

    if let Some(ctx) = scope_ctx {
        let audit_target = is_multi_repo.then(|| {
            (
                multi_overall_target.clone(),
                is_external_spec_root_here,
            )
        });
        md.push(openspec_repo_scope_audit_section_for_target(
            ctx,
            audit_target.as_ref().map(|(p, ext)| (p.as_path(), *ext)),
        ));
    }

    md.push(
        "\n## 两段式规划流程与一体化要求（本次一次出齐，禁止分步等待或漏项）\n\
         1. **Phase 1 并行代码探索与约束对齐**：先阅读总需求提案 `proposal.md`；建议主 Agent 并行拉起只读 Subagent 按关键词精准查阅各涉事业务子仓（以及聚合根下未挂载候选仓，如有）的关键代码、既有业务规则文档（如 `docs/architecture.md`）与现网接口，各自提炼结构化设计摘要；多仓场景下先核对跨仓入口/服务端/提供方开放范围一致、新字段/事件从产生到消费的端到端链路以及多实例本地资源归属，必要时在主仓变更目录写入 `design-constraints.md` 收敛共识；**尚未确定的产品细节显式标记待产品确认，不要臆造写入 `specs/` 与 `tasks.md`**；\n\
         2. **Phase 2 并行产出全套规划工件**：基于统一对齐后的结论，在**本次执行中一次性同步生成**（用户全局规则与仓库自身 `openspec/config.yaml` / `docs/architecture.md` 优先级高于 Arbiter 内置通用默认模板）：\n\
            - **技术方案（`design.md`）**：严格遵循下方 6 章标准骨架与 Mermaid 图表规范；\n\
            - **协议与增量规范（`specs/<capability>/spec.md`）**：涉及 HTTP API、RPC/Thrift/Proto、MQ 事件、配置 Schema 或 DB DDL 等协议变更时，一并定义完整接口契约与 delta spec 场景，并放在**涉及该协议的业务子仓目录下（不要全部堆在单一仓库）**；\n\
            - **实施任务清单（`tasks.md`）**：严格遵循下方任务格式与验证绑定规范（含「动词 + 对象 + 涉及文件路径/模块 + 关联 `design.md` 章节 + 完成验证方式」，DDL 与跨仓契约独立作第一组阻塞后续组；**禁止拆出单元测试任务或将执行测试方法写入验证条件**），方便后续主 Agent 拉起 Subagent 并发编码；\n\
            - **自测计划（`test-plan.md`）**：仅面向验收/手工/接口自测场景，覆盖主流程、异常边界、幂等并发与存量回归用例（严禁写入新增或执行单元测试要求；编译命令默认跳过测试）；\n\
            - **按需提取交付辅助文件（无变更则跳过）**：若 `design.md` 涉及建表或 DDL 变更，同步提取至 `changes.sql`；若涉及配置变更（无论使用何种配置中心或本地配置），同步提取至 `config-changes.properties`（或按项目配置格式用 `config-changes.yaml`，**文件名统一为 `config-changes.*`，不要加 `apollo-` / `nacos-` 等配置中心前缀**）。"
            .to_string(),
    );
    md.push(openspec_design_skeleton_section().to_string());
    if is_multi_repo {
        md.push(openspec_overall_design_skeleton_section().to_string());
    }
    md.push(openspec_tasks_format_rules_section().to_string());
    md.push(openspec_tasks_prewrite_guard_section().to_string());
    md.push(openspec_test_plan_skeleton_section().to_string());
    md.push(openspec_cohesive_doc_rules_section().to_string());
    md.push(openspec_chinese_doc_constraints_section().to_string());

    if is_multi_repo {
        let primary_entry = primary_repo
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|name| business_repos.iter().find(|(n, _)| n == name))
            .or_else(|| business_repos.first());
        let (p_name, p_path) = primary_entry.expect("business_repos len >= 2");
        let primary_sub_dir = resolve_subrepo_change_dir(p_path, change, change_id);
        let overall_path = if is_external_spec_root_here {
            multi_overall_target.clone()
        } else {
            primary_sub_dir.join("overall-design.md")
        };

        let hub_rule_line = if is_external_spec_root_here {
            format!(
                "- **需求总仓 (SpecHub `{}`) 铁律**: 总仓存放总需求提案 `proposal.md` 与多有效业务仓跨仓共享全局方案 `overall-design.md`（双份并存时仅以 SpecHub 版本为准，旧主仓副本仅在 SpecHub 缺失时只读兜底）；**严禁将 `design-constraints.md`、`design.md`、`specs/`、`tasks.md`、`test-plan.md`、`changes.sql`、`config-changes.*` 写入需求总仓！** **严禁为绕过校验向总仓 `.openspec.yaml` 补写 `skip_specs: true`**（`arbiter-ctl spec validate` 已在总分仓模式下自动豁免总仓无 `specs/`）；",
                change_dir.display()
            )
        } else {
            format!(
                "- **无外部 SpecHub 兜底铁律**: 需求总仓（`{}`）仅存放总需求提案 `proposal.md`，**严禁将 `overall-design.md`、`design-constraints.md`、`design.md`、`specs/`、`tasks.md`、`test-plan.md`、`changes.sql`、`config-changes.*` 写入需求总仓！** **严禁为绕过校验向总仓 `.openspec.yaml` 补写 `skip_specs: true`**；全局方案回退落盘至主业务仓变更目录（双份并存时仅以主业务仓版本为准）。",
                change_dir.display()
            )
        };
        let overall_rule_line = if is_external_spec_root_here {
            format!(
                "- **全局技术方案（仅当扣除 `--kind redundant` 后有效需改造业务仓数 `>= 2` 时落盘至外部 SpecHub 变更目录；若仅剩 1 个有效仓严禁生成）**: `{}`",
                overall_path.display()
            )
        } else {
            format!(
                "- **全局技术方案（仅当扣除 `--kind redundant` 后有效需改造业务仓数 `>= 2` 时落盘至主业务仓变更目录（无外部 SpecHub 时回退主业务仓兜底）；若仅剩 1 个有效仓严禁生成）**: `{}`",
                overall_path.display()
            )
        };
        md.push(format!(
            "\n## 多子仓协同规则与选定主仓（{p_name}）\n\
             - **选定主仓**: `{p_name}`\n\
             {hub_rule_line}\n\
             {overall_rule_line}\n\
               - **禁止简单拼凑各子仓方案！** 请以端到端全局视角撰写：\n\
                 1) 系统边界与各子仓职责划分矩阵；\n\
                 2) 跨仓调用时序图（Mermaid `sequenceDiagram`）与完整数据流；\n\
                 3) 跨仓协议对齐索引（列出每个涉及仓 `specs/` 契约链接）；\n\
                 4) 分布式事务/最终一致性、状态机对齐、错误码与降级兜底策略；\n\
                 5) 跨仓上线依赖顺序（发布先后/兼容窗口）与灰度回滚方案。\n\
             - **冗余仓排除**: 若某个已挂载业务仓无需改动并已上报 `--kind redundant`，严禁在其目录生成任何规划文档，保留仓文档亦严禁提及该冗余仓改造或“需卸载/移除 Worktree”；\n\
             - **协议存放原则**: 凡涉及接口/MQ/Schema/DDL 的契约规范，必须同步生成在**实际涉及改造的业务子仓**的 `specs/<capability>/spec.md` 中，不可全塞在一个仓库。"
        ));
        if let Some(clause) =
            external_spec_hub_proposal_readonly_clause(spec_root, business_repos, change)
        {
            md.push(clause);
        }

        md.push("\n## 各业务子仓精确落盘路径（含主仓）".to_string());
        for (repo_name, repo_path) in business_repos {
            let sub_dir = resolve_subrepo_change_dir(repo_path, change, change_id);
            let is_primary = repo_name == p_name;
            let tag = if is_primary { " [主仓]" } else { "" };
            md.push(format!("\n### `{repo_name}`{tag}"));
            if is_primary {
                if !is_external_spec_root_here {
                    md.push(format!(
                        "- 全局方案（仅有效需改造业务仓 >= 2 时生成）: `{}`",
                        sub_dir.join("overall-design.md").display()
                    ));
                }
                md.push(format!(
                    "- 跨仓对齐约束（多仓收敛时按需落盘）: `{}`",
                    sub_dir.join("design-constraints.md").display()
                ));
            }
            md.push(format!("- 本仓方案: `{}`", sub_dir.join("design.md").display()));
            md.push(format!(
                "- 协议与规范（按需生成）: `{}/<capability>/spec.md`",
                sub_dir.join("specs").display()
            ));
            md.push(format!("- 实施清单: `{}`", sub_dir.join("tasks.md").display()));
            md.push(format!("- 自测计划: `{}`", sub_dir.join("test-plan.md").display()));
            md.push(format!(
                "- 按需辅助交付（无变更跳过）: `{}`、`config-changes.properties`（或 `.yaml`）",
                sub_dir.join("changes.sql").display()
            ));
        }

        md.push(
            "\n## 完成后自检\n\
             执行 `arbiter-ctl spec validate`（如有格式/引用问题直接修正；总分仓模式已自动豁免总仓无 `specs/`，严禁向总仓 `.openspec.yaml` 补写 `skip_specs: true`）及 `arbiter-ctl spec status` 确认各仓方案、协议、任务与自测计划均已正确识别；校验通过后执行 `arbiter-ctl spec sync-design` 闭合方案同步状态，并向用户汇报全局方案结论、待确认事项（如有）与各仓产出文件清单。"
                .to_string(),
        );
        fs::write(&prompt_path, md.join("\n"))?;

        let short_title = if is_partial_planning {
            "OpenSpec 多仓一体化规划补全"
        } else {
            "OpenSpec 多仓规划补全"
        };
        let overall_deliverable = if is_external_spec_root_here {
            "**外部 SpecHub 跨仓共享全局方案 (`overall-design.md`，仅有效需改仓 >= 2 时生成，外部 SpecHub `proposal.md` 严格只读) + 各需改子仓 `design.md` / `tasks.md` / `test-plan.md` + 各涉及仓协议 (`specs/`) + 按需 `changes.sql` / `config-changes.*`**（需求总仓仅存放 `proposal.md` 与共享 `overall-design.md`，冗余仓不生成规划文档）"
        } else {
            "**主业务仓跨仓共享全局方案 (`overall-design.md`，仅有效需改仓 >= 2 时生成；无外部 SpecHub 时回退主业务仓兜底) + 各需改子仓 `design.md` / `tasks.md` / `test-plan.md` + 各涉及仓协议 (`specs/`) + 按需 `changes.sql` / `config-changes.*`**（需求总仓仅保留 `proposal.md`，冗余仓不生成规划文档）"
        };
        let short_msg = format!(
            "[{short_title} · Change: {change} · 主仓: {p_name}]\n\
             请先并行探索各业务子仓（及聚合根下相关只读子仓）关键代码并对齐跨仓约束，然后一次性产出：{overall_deliverable}。\n\
             完整路径清单与约束见：`{}`\n\
             完成后请执行 `arbiter-ctl spec validate`、`arbiter-ctl spec status` 与 `arbiter-ctl spec sync-design` 并汇报摘要。",
            prompt_path.display()
        );
        Ok((prompt_path, short_msg))
    } else if is_zero_business_worktree {
        let auto_mode = scope_ctx.is_some_and(|ctx| ctx.auto_mount_missing_repos);
        md.push("\n## 0 业务仓探索规划规范（严禁回退写入需求总仓 SpecHub）".to_string());
        md.push(format!(
            "- **需求总仓 (SpecHub `{}`) 铁律**：当前 Worktree 尚未挂载任何业务子仓，总仓**仅保留总需求提案 `proposal.md`**！**严禁将 `design.md`、`overall-design.md`、`specs/`、`tasks.md`、`test-plan.md`、`changes.sql`、`config-changes.*` 回退写入需求总仓，也严禁向总仓 `.openspec.yaml` 补写 `skip_specs: true`**。",
            change_dir.display()
        ));
        if auto_mode {
            md.push(
                "- **自动补充探索流程**：\n  \
                 1. 先并行拉起只读 Subagent 按绝对路径只读勘察上方「未挂载候选仓清单」源码（聚合根下未挂载仓天然只读可读，严禁建 symlink）；\n  \
                 2. 仅对确认需要修改代码的候选仓调用 `arbiter-ctl repo add <repo>` 挂载为业务子仓，并同步调用 `arbiter-ctl repo suggest <repo> --kind auto-mounted --reason \"...\"`（仅需只读查阅的仓直接按绝对路径读取，无需申报或挂载）；\n  \
                 3. 按挂载后最终有效需改造业务仓数一次性在各业务子仓变更目录生成方案：**若最终有效业务仓数 `>= 2`**，须在外部规范总仓（SpecHub）变更目录同步生成跨仓共享 `overall-design.md`（使用上方 5 章骨架，路径见 `repo add` 返回的 `overall_design_path`，统一为 `<spec_root>/openspec/changes/<slug>/overall-design.md`，同时外部 SpecHub `proposal.md` 严格只读）；**若最终仅 1 个有效业务仓，严禁生成 `overall-design.md`**；\n  \
                 4. 完成后执行 `arbiter-ctl spec validate`、`arbiter-ctl spec status` 与 `arbiter-ctl spec sync-design` 并汇报摘要。"
                    .to_string(),
            );
        } else {
            md.push(
                "- **手动确认探索流程**：\n  \
                 1. 先并行拉起只读 Subagent 按绝对路径只读勘察上方「未挂载候选仓清单」源码，识别本需求实际需改造的仓库（聚合根下未挂载仓天然只读可读，严禁建 symlink）；\n  \
                 2. 仅对需修改代码的候选仓逐一执行 `arbiter-ctl repo suggest <repo> --kind missing --pause --reason \"...\"` 上报（仅需只读查阅的仓直接按绝对路径读取，无需申报或挂载）；\n  \
                 3. **严禁在未挂载业务子仓前写入任何规划文档，也严禁回退写入需求总仓**，向用户汇报探索结论与建议挂载清单后立即暂停等待用户确认（确认挂载后自动续跑生成方案）。"
                    .to_string(),
            );
        }
        fs::write(&prompt_path, md.join("\n"))?;

        let short_msg = if auto_mode {
            format!(
                "[OpenSpec 0 业务仓探索与自动规划 · Change: {change}]\n\
                 当前 Worktree 尚未挂载业务子仓，请先并行只读探索候选仓代码并仅对需改造仓用 `arbiter-ctl repo add <repo>` 挂载（同步 `--kind auto-mounted`；仅只读查阅的仓直接按绝对路径读取），再按最终有效仓数在对应业务子仓目录产出方案（**严禁回退写入需求总仓 SpecHub**；仅 1 仓勿生成 `overall-design.md`）。\n\
                 完整指令见：`{}`\n\
                 完成后请执行 `arbiter-ctl spec validate`、`arbiter-ctl spec status` 与 `arbiter-ctl spec sync-design` 并汇报摘要。",
                prompt_path.display()
            )
        } else {
            format!(
                "[OpenSpec 0 业务仓只读探索 · Change: {change}]\n\
                 当前 Worktree 尚未挂载业务子仓，请先并行只读探索候选仓代码并执行 `arbiter-ctl repo suggest <repo> --kind missing --pause --reason \"...\"` 上报需改造仓后暂停等待用户确认（**严禁写入任何方案文件或回退写入需求总仓 SpecHub**）。\n\
                 完整指令见：`{}`",
                prompt_path.display()
            )
        };
        Ok((prompt_path, short_msg))
    } else {
        let target_dir = if let Some((_, repo_path)) = business_repos.first() {
            resolve_subrepo_change_dir(repo_path, change, change_id)
        } else {
            change_dir.clone()
        };
        let has_spechub_split = business_repos.len() == 1 && !same_dir_path(&target_dir, &change_dir);
        md.push("\n## 单仓库规划规范".to_string());
        if can_auto_expand_to_multi {
            let auto_expand_target = if is_external_spec_root_here {
                "须在外部规范总仓（SpecHub）变更目录自动生成跨仓共享 `overall-design.md`（参见 `repo add` 返回的 `overall_design_path`，同时外部 SpecHub `proposal.md` 严格只读）"
            } else {
                "须在选定主业务仓变更目录自动生成跨仓共享 `overall-design.md`（无外部 SpecHub 时回退主业务仓兜底，参见 `repo add` 返回的 `overall_design_path`）"
            };
            md.push(format!(
                "- **当前初始为单子仓库，但已开启自动补充候选仓**：若维持单仓则不要生成 `overall-design.md`；**若经 `arbiter-ctl repo add` 自动补充后有效需改造业务仓数 `>= 2`，{auto_expand_target}**。"
            ));
        } else {
            md.push(
                "- **当前为单子仓库模式：不要生成 `overall-design.md`（无需冗余全局方案文件）**。"
                    .to_string(),
            );
        }
        if has_spechub_split {
            md.push(format!(
                "- 需求总仓 `{}` 仅保留 `proposal.md`（严禁向总仓 `.openspec.yaml` 补写 `skip_specs: true`）；本仓所有设计、协议、任务与自测计划全部落在本子仓变更目录 `{}`：",
                change_dir.display(),
                target_dir.display()
            ));
        } else {
            md.push(format!("- 目标变更目录: `{}`", target_dir.display()));
        }
        md.push(format!(
            "- 技术方案: `{}`",
            target_dir.join("design.md").display()
        ));
        md.push(format!(
            "- 协议与增量规范（涉及接口/数据结构时必须同步生成）: `{}/<capability>/spec.md`",
            target_dir.join("specs").display()
        ));
        md.push(format!(
            "- 实施清单: `{}`",
            target_dir.join("tasks.md").display()
        ));
        md.push(format!(
            "- 自测计划: `{}`",
            target_dir.join("test-plan.md").display()
        ));
        md.push(format!(
            "- 按需辅助交付（无变更跳过）: `{}`、`config-changes.properties`（或 `.yaml`）",
            target_dir.join("changes.sql").display()
        ));
        md.push(
            "\n## 完成后自检\n\
             执行 `arbiter-ctl spec validate`（如有格式/引用问题直接修正；总分仓模式已自动豁免总仓无 `specs/`，严禁向总仓 `.openspec.yaml` 补写 `skip_specs: true`）及 `arbiter-ctl spec status` 确认方案、协议、任务与自测计划已完整同步；校验通过后执行 `arbiter-ctl spec sync-design` 闭合方案同步状态，并汇报摘要。"
                .to_string(),
        );
        fs::write(&prompt_path, md.join("\n"))?;

        let overall_hint = if can_auto_expand_to_multi {
            if is_external_spec_root_here {
                "（若自动补仓后业务仓 >= 2 则须在外部 SpecHub 变更目录同步产出共享 `overall-design.md`，路径见 `overall_design_path`；仍为单仓则勿生成 `overall-design.md`）"
            } else {
                "（若自动补仓后业务仓 >= 2 则须在主业务仓变更目录同步产出共享 `overall-design.md`，无外部 SpecHub 时回退主业务仓兜底，路径见 `overall_design_path`；仍为单仓则勿生成 `overall-design.md`）"
            }
        } else {
            "（单仓勿生成 `overall-design.md`）"
        };
        let short_title = if is_partial_planning {
            "OpenSpec 一体化规划补全"
        } else {
            "OpenSpec 单仓规划补全"
        };
        let short_msg = format!(
            "[{short_title} · Change: {change}]\n\
             请先探索关键代码再一次性产出：**技术方案 (`design.md`) + 涉及协议 (`specs/`) + 实施清单 (`tasks.md`) + 自测计划 (`test-plan.md`) + 按需 `changes.sql` / `config-changes.*`**{overall_hint}。\n\
             完整指令与落盘路径见：`{}`\n\
             完成后请执行 `arbiter-ctl spec validate`、`arbiter-ctl spec status` 与 `arbiter-ctl spec sync-design` 并汇报摘要。",
            prompt_path.display()
        );
        Ok((prompt_path, short_msg))
    }
}

/// 生成「纯主 Agent 内置 Subagent 一键并行开发」编排上下文与短派发指令（支持是否有外部 Reviewer 闭环模式）
#[allow(clippy::too_many_arguments)]
pub fn prepare_openspec_parallel_apply_dispatch_ex(
    spec_root: &Path,
    change: &str,
    prompt_dir: &Path,
    business_repos: &[(String, PathBuf)],
    primary_repo: Option<&str>,
    change_id: Option<&str>,
    tasks: &[ParallelApplyTask],
    has_external_reviewer: bool,
) -> Result<(PathBuf, String)> {
    fs::create_dir_all(prompt_dir)?;
    let change_dir = spec_root.join("openspec").join("changes").join(change);
    let prompt_path = prompt_dir.join(format!("parallel-apply-{change}.md"));
    let is_multi_repo = business_repos.len() >= 2;
    let external_spec_hub = is_external_spec_root(spec_root, business_repos);
    let has_container_root = is_multi_repo
        || business_repos.first().is_some_and(|(_, repo_path)| {
            !arbiter_workspace::paths_equal_normalized(spec_root, repo_path)
                && spec_root.parent().is_some_and(|spec_parent| {
                    repo_path.parent().is_some_and(|repo_parent| {
                        arbiter_workspace::paths_equal_normalized(spec_parent, repo_parent)
                            && !repo_parent.join(".git").exists()
                    })
                })
        });
    let ready_cnt = tasks.iter().filter(|t| t.ready).count();

    let mut md = vec![
        format!("# OpenSpec 一键并行开发指令（主 Agent + 内置 Subagent 并发与质量闭环）· {change}\n"),
        openspec_rule_priority_header().to_string(),
    ];
    let container_git_guard = if has_container_root {
        "（当前 Worktree 挂载多个子仓，容器根目录非 Git 仓库，排查未提交改动须对具体子仓路径执行 `git -C <子仓目录> status -s`，严禁在容器根目录执行裸 `git status`/`git diff`）"
    } else {
        ""
    };
    md.push(format!(
        "## 执行模型、分级节奏与写边界控制\n\
         - **你当前是唯一主 Agent（Orchestrator）**，严禁逐条串行亲自写完所有任务！\n\
         - **分级执行节奏**：\n\
           - **轻量节奏**（小改动/单模块聚焦任务）：划分聚焦 Subagent 并行实施后，执行对应编译与静态校验（未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试）即可推进；\n\
           - **标准节奏**（跨模块/多仓/涉及状态机或 DDL 契约）：严格分波次并发、全量编译/静态校验（编译默认跳过测试）与独立只读复核；\n\
         - **保护既有现场与严格写边界**：进入实现前先识别工作区已有的未提交改动{container_git_guard}，为每个并发 Subagent 明确划定文件/模块写边界（严禁越界修改无关文件或并发编辑同一文件；共享接口与配置由主 Agent 先对齐或放在前置波次）；严禁执行 `git stash`、`git commit`、`git push`、`git merge` 或 `openspec archive`。\n\
         - 请根据下方子仓与任务波次，**调用你自身的 Subagent 工具并行分派编码任务**，你在主会话统筹：对齐接口契约、划清并发 Subagent 的文件写边界避免覆盖冲突、统筹验证与独立审查闭环。"
    ));

    if is_multi_repo {
        let primary_name = primary_repo
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter(|name| business_repos.iter().any(|(n, _)| n == name))
            .or_else(|| business_repos.first().map(|(n, _)| n.as_str()))
            .unwrap_or("primary");
        let overall_label = if external_spec_hub {
            "外部 SpecHub 变更目录的跨仓共享 `overall-design.md`"
        } else {
            "主仓 `overall-design.md`"
        };
        md.push(format!(
            "\n## 多子仓两级并发战略（选定主仓: `{primary_name}`）\n\
             1. **先读全局与协议对齐**：先快速阅读{overall_label}与各涉事子仓 `specs/` 协议文件，确保跨仓 DTO/API/MQ 契约口径完全一致；\n\
             2. **一级并发（跨子仓并行）**：同时为多个业务子仓派发 Subagent 并发开发，不要等一个子仓写完再启动下一个子仓；\n\
             3. **二级并发（子仓内多任务并行）**：在每个子仓内部，只要多个任务无前置依赖且修改文件不重叠，也并行拉起多个 Subagent 同时开发（共享文件先切好接口或按波次串联）。"
        ));
    } else {
        let wave_advance_step = if has_external_reviewer {
            "3. 后续波次依赖解锁推进：主 Agent 等待当前波次外部审查通过，系统会自动将下一波次标为 `Doing` 并唤醒续推并发拉起 Subagent；相同文件修改必须合并到同一个 Subagent 或分波次执行防冲突。"
        } else {
            "3. 当前为**极速模式**，无需等待外部审查；每收一项 Subagent 实现汇报即执行 `arbiter-ctl spec done`（`spec submit` 同样直通完成），双侧落盘成功后系统即按依赖自动将下一波次标为 `Doing` 并唤醒续推并发拉起 Subagent；随后由主 Agent 按仓统一编译一次，若编译失败则对受影响任务执行 `arbiter-ctl spec reopen <task-key> \"编译失败回退\"` 退回修复；相同文件修改必须合并到同一个 Subagent 或分波次执行防冲突。"
        };
        md.push(format!(
            "\n## 单仓并发实施战略\n\
             1. 先阅读 `design.md`、`specs/` 与 `test-plan.md`；\n\
             2. 对下方「Wave 1（当前就绪）」任务按文件/模块边界切分给多个内置 Subagent **并发执行**；\n\
             {wave_advance_step}"
        ));
    }

    md.push("\n## 规范与工作目录映射".to_string());
    md.push(format!("- 总需求提案目录: `{}`", change_dir.display()));
    if has_container_root {
        md.push(
            "- **容器根目录 Git 约束**: 当前 Worktree 挂载多个子仓（含 SpecHub 与业务仓），容器根目录本身为非 Git 目录（不含 `.git`），严禁在容器根目录执行裸 `git status`/`git diff`；排查改动请对下方具体子仓路径执行 `git -C <子仓路径> status -s`。"
                .to_string(),
        );
    }
    if !business_repos.is_empty() {
        let primary_name = primary_repo
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| business_repos[0].0.as_str());
        for (rname, rpath) in business_repos {
            let sub_dir = resolve_subrepo_change_dir(rpath, change, change_id);
            let role_tag = if is_multi_repo && rname == primary_name {
                if external_spec_hub {
                    " [主仓]"
                } else {
                    " [主仓 · 含 overall-design.md]"
                }
            } else {
                ""
            };
            md.push(format!(
                "- `{rname}`{role_tag}: 代码目录 `{}` · OpenSpec 目录 `{}`",
                rpath.display(),
                sub_dir.display()
            ));
        }
    }

    let wave1: Vec<&ParallelApplyTask> = tasks.iter().filter(|t| t.ready).collect();
    let later: Vec<&ParallelApplyTask> = tasks.iter().filter(|t| !t.ready).collect();

    md.push(format!(
        "\n## Wave 1 · 立即并发任务（共 {} 项）",
        wave1.len()
    ));
    if wave1.is_empty() {
        md.push("- （当前无直接未阻塞待办，请检查下方带依赖任务或现有任务状态）".to_string());
    } else {
        let mut by_repo: Vec<(String, Vec<&ParallelApplyTask>)> = Vec::new();
        for t in wave1 {
            let rkey = t
                .repo_name
                .clone()
                .unwrap_or_else(|| "默认工作区".to_string());
            if let Some((_, list)) = by_repo.iter_mut().find(|(k, _)| k == &rkey) {
                list.push(t);
            } else {
                by_repo.push((rkey, vec![t]));
            }
        }
        for (rkey, list) in by_repo {
            md.push(format!("\n### 子仓 / 域: `{rkey}`"));
            for t in list {
                let grp = if t.group.trim().is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", t.group.trim())
                };
                md.push(format!("- `{}`{grp}: {}", t.key, t.title));
            }
        }
    }

    if !later.is_empty() {
        md.push(format!(
            "\n## 后续波次 · 带前置依赖任务（共 {} 项，前置完成后并发）",
            later.len()
        ));
        for t in later {
            let rtag = t
                .repo_name
                .as_deref()
                .map(|r| format!("[{r}] "))
                .unwrap_or_default();
            let deps = if t.depends_on.is_empty() {
                String::new()
            } else {
                format!("（依赖: {}）", t.depends_on.join(", "))
            };
            md.push(format!("- {rtag}`{}`: {}{deps}", t.key, t.title));
        }
    }

    // 严格互审 / 极速模式双档引导文案：严格互审提交后进入 `Review` 交由外部审查；极速模式直接完成并解锁下游
    let (step1_clause, step2_clause, review_and_close_clause, short_mode_hint): (
        &str,
        &str,
        String,
        String,
    ) = if has_external_reviewer {
        (
            "1. **按仓统一编译波次后逐项提交并等待批次汇总审阅（严禁同仓并发编译、严禁预先手改 `[x]`）**：无需重复执行 `arbiter-ctl spec claim <task-key>`，本波次任务已标为 `Doing` 并归属当前主控；同批并发 Subagent 各自聚焦归属任务与文件写边界实现，**严禁并发 Subagent 各自运行同仓编译**；待 Subagent 实现汇报后，由**主 Agent 统筹按子仓对本波次就绪任务统一编译与静态校验一次**（未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试），通过后主 Agent 应立即单点顺序执行 `arbiter-ctl spec submit <task-key> \"改动与校验摘要\"` 推入 `Review` 态并执行 `arbiter-ctl spec status` 实时刷新看板进度（**不要等待全部外部条件齐备才触发下游，同批无其他进行中任务时系统立即投递审查；若仍有同伴进行中，系统轻量汇聚为单份审查交接包，并在同批开发终端全部空闲且距末次提交满 10s 时汇聚投递，最长不超过首次提交后 30s 封顶强制投递**）。提交后等待外部 Reviewer 通过 `arbiter-ctl spec review-batch` / `arbiter-ctl spec approve` 统一裁决（**严禁单条提交后催审、严禁跳过外部审查或自批、严禁多个并发 Subagent 直接修改同一个 `tasks.md`，也严禁开发侧预先手改 `[x]`**）；",
            "2. **后续波次依赖解锁推进**：当前波次按仓统一编译通过并逐项 `spec submit` 进入 `Review` 后即可结束本轮等待外部审查；前置依赖全部通过审批后，系统会自动将直接解锁的下一波次标为 `Doing` 并唤醒主 Agent 续推并发（无需手动轮询或重复执行 `arbiter-ctl spec claim`）；",
            "3. **机器校验先于语义审查（严格互审模式）**：禁止并发 Subagent 在同仓各自编译；本波次就绪任务必须由主 Agent 按子仓统一编译与静态校验通过一次（未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试；机器校验未通过不得进入审查或提交），再单点逐项执行 `arbiter-ctl spec submit <task-key> \"改动与校验摘要\"` 进入 `Review` 等待批次汇总交由外部 Reviewer 统一审阅裁决（**严禁单条提交后催审、严禁跳过外部审查或自批、严禁预先手改 `tasks.md` 为 `[x]`，统一由 `arbiter-ctl spec review-batch` / `arbiter-ctl spec approve` 勾选 `[x]`**）；站内波次修复或被外部 Reviewer 退回/重开后，**严禁 Fixer 自证关闭**，必须重新按仓跑通编译与静态校验并由独立只读 Reviewer Subagent 基于最新磁盘源码复核后再重新提交外部审批；".to_string(),
            "同批 Subagent 各自聚焦归属范围实施（**严禁同仓并发各自编译**）；由**主 Agent 按子仓对本就绪波次统一编译与静态校验一次（默认跳过测试）**通过后，立即单点顺序执行 `arbiter-ctl spec submit <task-key> \"改动与校验摘要\"` 进入 `Review`（同批无其他进行中任务时立即投递，仍有同伴进行中时在同批开发终端全部空闲且距末次提交满 10s 时汇聚投递，最长不超过首次提交后 30s 封顶投递），当前波次提交后即可结束本轮等待外部 Reviewer 按批审阅（不逐条发碎包、不阻塞独立下游 wave；**严禁单条提交后催审、严禁跳过外部审查或自批、严禁预先手改 `[x]`**，统一由外部审查通过 `spec review-batch` / `spec approve` 勾选 `[x]`，且严禁并发写同一个 `tasks.md`）；前置通过后系统会自动将直接解锁的后续波次标为 `Doing` 并唤醒主控续推（无需手动轮询或重复 `arbiter-ctl spec claim`）；严格遵循机器校验先于语义审查、严禁 Fixer 自证关闭、修复上限 5 轮及同问题连续 2 次失败熔断交人。".to_string(),
        )
    } else {
        (
            "1. **收汇报即直通完成并由主 Agent 按仓统一编译（严禁同仓并发编译、严禁预先手改 `[x]`）**：无需重复执行 `arbiter-ctl spec claim <task-key>`，本波次任务已标为 `Doing` 并归属当前主控；同批并发 Subagent 各自聚焦归属任务与文件写边界实现，**严禁并发 Subagent 各自运行同仓编译**；**每收一项 Subagent 实现汇报，主 Agent 应立即单点执行 `arbiter-ctl spec done <task-key> \"改动与校验摘要\"`**（`arbiter-ctl spec submit <task-key> \"改动与校验摘要\"` 在极速模式下同样直通完成）置为 `Done`、自动勾选 `tasks.md` 并解锁下游，并在本波次各子仓实现汇聚后由**主 Agent 按仓统一编译与静态校验一次**（未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试）；**若统一编译失败，立即对受影响任务执行 `arbiter-ctl spec reopen <task-key> \"编译失败回退\"` 退回待办并修复**；当前为**极速模式**，无需等待外部审查或人工催审；",
            "2. **后续波次依赖解锁推进**：逐项 `spec done` 后系统会自动按依赖解锁并续推下游波次，将下一波次标为 `Doing` 并唤醒主 Agent 续推并发（无需手动轮询或重复执行 `arbiter-ctl spec claim`）；",
            "3. **按仓统一编译与极速直通收口（极速模式）**：禁止并发 Subagent 在同仓各自编译；每完成一项汇报即执行 `arbiter-ctl spec done <task-key> \"改动与校验摘要\"`（`arbiter-ctl spec submit <task-key> \"改动与校验摘要\"` 同样直通完成）置 `Done` 并勾选 `tasks.md`（不进入 `Review` 等待外部审查），随后由主 Agent 按子仓统一编译与静态校验一次（未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试）；机器校验未通过不得进入最终收口，若统一编译未通过，必须立即对受影响任务执行 `arbiter-ctl spec reopen <task-key> \"编译失败回退\"` 退回待办修复；站内修复后**严禁 Fixer 自证关闭**，必须重新按仓跑通编译与静态校验并由独立只读 Reviewer Subagent 基于最新磁盘源码复核后再提交；".to_string(),
            "同批 Subagent 各自聚焦归属范围实施（**严禁同仓并发各自编译**）；每收一项汇报即由主 Agent 单点执行 `arbiter-ctl spec done <task-key> \"改动与校验摘要\"`（`arbiter-ctl spec submit <task-key>` 同样直通完成）直接完成并自动勾选 `tasks.md`，最后由**主 Agent 按子仓统一编译与静态校验一次（默认跳过测试）**，若统一编译失败则立即对受影响任务执行 `arbiter-ctl spec reopen <task-key> \"编译失败回退\"`；无需等待外部审查，系统会自动解锁并续推后续波次（无需手动轮询或重复 `arbiter-ctl spec claim`）；严格遵循按仓统一编译先于语义回归、严禁 Fixer 自证关闭、修复上限 5 轮及同问题连续 2 次失败熔断交人。".to_string(),
        )
    };

    md.push(format!(
        "\n## 质量闭环、止损熔断与收尾要求\n\
         {step1_clause}\n\
         {step2_clause}\n\
         {review_and_close_clause}\n\
         4. **修复轮次上限与连续失败熔断止损**：闭环修复**最大轮次上限默认 5 轮**；若**同一问题连续 2 次修复失败，必须立即停止循环熔断**，整理已尝试方案、失败报错与当前磁盘现场，**交由人工介入决策**（严禁无限重试空耗）；\n\
         5. **收尾清爽**：全部通过后清理临时过程文件，执行 `arbiter-ctl spec status` 确认最终进度，向用户汇报改动文件清单、编译/静态校验结果与剩余人工/联调项。"
    ));
    md.push("\n## 人工项忽略约定".to_string());
    md.push(DEV_IGNORE_MANUAL_ITEMS_CLAUSE_PARALLEL.to_string());
    if has_external_reviewer {
        md.push(CODE_REVIEW_SCOPE_GUARD.to_string());
    }

    fs::write(&prompt_path, md.join("\n"))?;

    let scope_desc = if is_multi_repo {
        format!("{} 个子仓两级并发（多仓并行 + 单仓多任务并行）", business_repos.len())
    } else {
        "单仓多任务并发".to_string()
    };
    let mut short_msg = format!(
        "[OpenSpec 一键并行开发 · Change: {change} · {scope_desc}]\n\
         请作为**主 Agent** 拉起内置 **Subagent** 并发开发（Wave 1 就绪 {ready_cnt} 项 / 共 {} 项，禁止串行逐条写）：\n\
         - 详细并发分派清单、工作目录映射与审查收尾要求见：`{}`\n\
         - {short_mode_hint}",
        tasks.len(),
        prompt_path.display()
    );
    short_msg.push('\n');
    short_msg.push_str(DEV_IGNORE_MANUAL_ITEMS_CLAUSE_PARALLEL);
    Ok((prompt_path, short_msg))
}

/// 生成「纯主 Agent 内置 Subagent 一键并行开发」编排上下文与短派发指令（兼容旧签名，默认无外部 Reviewer）
pub fn prepare_openspec_parallel_apply_dispatch(
    spec_root: &Path,
    change: &str,
    prompt_dir: &Path,
    business_repos: &[(String, PathBuf)],
    primary_repo: Option<&str>,
    change_id: Option<&str>,
    tasks: &[ParallelApplyTask],
) -> Result<(PathBuf, String)> {
    prepare_openspec_parallel_apply_dispatch_ex(
        spec_root,
        change,
        prompt_dir,
        business_repos,
        primary_repo,
        change_id,
        tasks,
        false,
    )
}

fn sanitize_wave_token(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(8)
        .collect();
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned
    }
}

/// 生成并行开发跨波次自动续推提示文件（按 `session_uid` + `dispatch_id` 隔离，兼容 `Scratch`）
#[allow(clippy::too_many_arguments)]
pub fn prepare_openspec_parallel_wave_continue_dispatch(
    spec_root: Option<&Path>,
    change: &str,
    prompt_dir: &Path,
    business_repos: &[(String, PathBuf)],
    primary_repo: Option<&str>,
    change_id: Option<&str>,
    session_uid: &str,
    dispatch_id: &str,
    wave_number: u32,
    completed_keys: &[String],
    wave_tasks: &[ParallelApplyTask],
    remaining_tasks: &[ParallelApplyTask],
    has_external_reviewer: bool,
) -> Result<(PathBuf, String)> {
    fs::create_dir_all(prompt_dir)?;
    let session_short = sanitize_wave_token(session_uid, "sess");
    let dispatch_short = sanitize_wave_token(dispatch_id, "disp");
    let clean_change = change.trim();
    let is_scratch = spec_root.is_none()
        || clean_change.is_empty()
        || clean_change.eq_ignore_ascii_case("scratch");
    let prompt_file = if is_scratch {
        format!("parallel-apply-scratch-{session_short}-wave-{wave_number}-{dispatch_short}.md")
    } else {
        let safe_change: String = clean_change
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        format!(
            "parallel-apply-{safe_change}-{session_short}-wave-{wave_number}-{dispatch_short}.md"
        )
    };
    let prompt_path = prompt_dir.join(prompt_file);
    let change_label = if clean_change.is_empty() {
        "scratch"
    } else {
        clean_change
    };
    let is_multi_repo = business_repos.len() >= 2;
    let has_container_root = is_multi_repo
        || spec_root.is_some_and(|root| {
            business_repos.first().is_some_and(|(_, repo_path)| {
                !arbiter_workspace::paths_equal_normalized(root, repo_path)
                    && root.parent().is_some_and(|spec_parent| {
                        repo_path.parent().is_some_and(|repo_parent| {
                            arbiter_workspace::paths_equal_normalized(spec_parent, repo_parent)
                                && !repo_parent.join(".git").exists()
                        })
                    })
            })
        });

    let mut md = vec![
        format!(
            "# OpenSpec 并行开发 · Wave {wave_number} 自动续推指令 · {change_label}\n"
        ),
        openspec_rule_priority_header().to_string(),
    ];
    let completed_desc = if completed_keys.is_empty() {
        "相关前置任务".to_string()
    } else {
        completed_keys
            .iter()
            .map(|k| format!("`#{}`", k.trim()))
            .collect::<Vec<_>>()
            .join("、")
    };
    let container_git_guard = if has_container_root {
        "（当前 Worktree 挂载多个子仓，容器根目录非 Git 仓库，排查改动须对具体子仓路径执行 `git -C <子仓目录> status -s`，严禁在容器根目录执行裸 `git status`/`git diff`）"
    } else {
        ""
    };
    md.push(format!(
        "## 前置收口与本波次接力说明\n\
         - 前置任务 {completed_desc} 已完成审批收口，系统已自动为你将本波次（Wave {wave_number}，共 {} 项）任务标记为 `Doing` 并发起续推。\n\
         - **无需重复执行 `arbiter-ctl spec claim`**，请直接按子仓与文件写边界拉起内置 Subagent 并发实施{container_git_guard}；严禁执行 `git stash`、`git commit`、`git push`、`git merge` 或 `openspec archive`。",
        wave_tasks.len()
    ));

    md.push("\n## 规范与工作目录映射".to_string());
    if let Some(root) = spec_root.filter(|_| !is_scratch) {
        let change_dir = root.join("openspec").join("changes").join(change_label);
        md.push(format!("- 总需求提案目录: `{}`", change_dir.display()));
    } else {
        md.push("- 当前为临时编排/单工作区模式（按以下工作目录与任务清单推进）。".to_string());
    }
    if has_container_root {
        md.push(
            "- **容器根目录 Git 约束**: 当前 Worktree 挂载多个子仓（含 SpecHub 与业务仓），容器根目录本身为非 Git 目录（不含 `.git`），严禁在容器根目录执行裸 `git status`/`git diff`；排查改动请对下方具体子仓路径执行 `git -C <子仓路径> status -s`。"
                .to_string(),
        );
    }
    if !business_repos.is_empty() {
        let external_spec_hub = spec_root
            .filter(|_| !is_scratch)
            .is_some_and(|sr| is_external_spec_root(sr, business_repos));
        let primary_name = primary_repo
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| business_repos[0].0.as_str());
        for (rname, rpath) in business_repos {
            let role_tag = if is_multi_repo && rname == primary_name {
                if external_spec_hub {
                    " [主仓]"
                } else {
                    " [主仓 · 含 overall-design.md]"
                }
            } else {
                ""
            };
            if is_scratch {
                md.push(format!("- `{rname}`{role_tag}: 代码目录 `{}`", rpath.display()));
            } else {
                let sub_dir = resolve_subrepo_change_dir(rpath, change_label, change_id);
                md.push(format!(
                    "- `{rname}`{role_tag}: 代码目录 `{}` · OpenSpec 目录 `{}`",
                    rpath.display(),
                    sub_dir.display()
                ));
            }
        }
    }

    md.push(format!(
        "\n## Wave {wave_number} · 本次已标 `Doing` 的并发任务（共 {} 项）",
        wave_tasks.len()
    ));
    let mut by_repo: Vec<(String, Vec<&ParallelApplyTask>)> = Vec::new();
    for t in wave_tasks {
        let rkey = t
            .repo_name
            .clone()
            .unwrap_or_else(|| "默认工作区".to_string());
        if let Some((_, list)) = by_repo.iter_mut().find(|(k, _)| k == &rkey) {
            list.push(t);
        } else {
            by_repo.push((rkey, vec![t]));
        }
    }
    for (rkey, list) in by_repo {
        md.push(format!("\n### 子仓 / 域: `{rkey}`"));
        for t in list {
            let grp = if t.group.trim().is_empty() {
                String::new()
            } else {
                format!(" [{}]", t.group.trim())
            };
            md.push(format!("- `{}`{grp}: {}", t.key, t.title));
        }
    }

    if !remaining_tasks.is_empty() {
        md.push(format!(
            "\n## 后续波次 · 仍待解锁任务（共 {} 项，前置通过后系统自动续推）",
            remaining_tasks.len()
        ));
        for t in remaining_tasks {
            let rtag = t
                .repo_name
                .as_deref()
                .map(|r| format!("[{r}] "))
                .unwrap_or_default();
            let deps = if t.depends_on.is_empty() {
                String::new()
            } else {
                format!("（依赖: {}）", t.depends_on.join(", "))
            };
            md.push(format!("- {rtag}`{}`: {}{deps}", t.key, t.title));
        }
    }

    let bug_ref = if is_scratch { "spec bug" } else { "bugs/BUG-*.md" };
    let (step1_clause, step2_clause, short_mode_hint): (&str, String, &str) = if has_external_reviewer {
        (
            "1. **无需重复 `spec claim`，按仓统一编译波次后逐项 `spec submit`**：本波次任务已处于 `Doing` 并归属当前主控，请立即拉起内置 Subagent 各自聚焦归属文件边界并发实现，**严禁并发 Subagent 在同仓各自运行编译**；待 Subagent 实现汇报后，由**主 Agent 统筹按子仓对该就绪波次统一编译与静态校验一次**（未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试），通过后再单点顺序执行 `arbiter-ctl spec submit <task-key> \"改动与校验摘要\"` 推入 `Review` 交由外部 Reviewer 统一审阅裁决（同批无其他进行中任务时立即投递审查；若仍有同伴进行中，系统会轻量汇聚并在同批开发终端全部空闲且距末次提交满 10s 时汇聚投递，最长不超过首次提交后 30s 封顶强制投递；**严禁单条提交后催审、严禁跳过外部审查或自批、严禁预先手改 `tasks.md` 为 `[x]`**）。",
            format!("2. **缺陷升级与后续波次自动接力**：实施/验证过程中若发现需产品拍板或影响全局的缺陷，按 `{bug_ref}` 规范记录 `arbiter-ctl spec bug report` 并在需要阻塞修复时及时挂接前置依赖；本波次全部提交 `Review` 后可结束本轮等待外部审查，前置通过后系统将继续自动推进后续解锁波次。"),
            "请立即拉起内置 Subagent 并发实施（严禁同仓并发各自编译）；由主 Agent 按子仓对本波次统一编译与静态校验一次（默认跳过测试）通过后，立即单点执行 `arbiter-ctl spec submit <task-key> \"改动与校验摘要\"` 等待批次外部审查（同批无其他进行中任务时立即投递，否则同批开发终端全部空闲且距末次提交满 10s / 首项提交满 30s 封顶汇聚投递；严禁预先手改 `[x]` 或跳过外部审查），提交完成后可结束本轮等待后续波次自动接力。",
        )
    } else {
        (
            "1. **无需重复 `spec claim`，每收汇报即直通完成并按仓统一编译**：本波次任务已处于 `Doing` 并归属当前主控，请立即拉起内置 Subagent 各自聚焦归属文件边界并发实现，**严禁并发 Subagent 在同仓各自运行编译**；**每收一项 Subagent 实现汇报，主 Agent 应立即单点执行 `arbiter-ctl spec done <task-key> \"改动与校验摘要\"`**（`arbiter-ctl spec submit <task-key> \"改动与校验摘要\"` 在极速模式下同样直通完成）置为 `Done`、自动勾选 `tasks.md` 并解锁下游，最后由**主 Agent 按子仓统一编译与静态校验一次**（未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试）；**若统一编译失败，立即对受影响任务执行 `arbiter-ctl spec reopen <task-key> \"编译失败回退\"` 退回待办并修复**；当前为极速模式，无需等待外部审查（**严禁预先手改 `tasks.md` 为 `[x]`**）。",
            format!("2. **缺陷升级与后续波次自动接力**：实施/验证过程中若发现需产品拍板或影响全局的缺陷，按 `{bug_ref}` 规范记录 `arbiter-ctl spec bug report` 并在需要阻塞修复时及时挂接前置依赖；本波次任务完成后系统将继续自动推进后续解锁波次。"),
            "请立即拉起内置 Subagent 并发实施（严禁同仓并发各自编译）；每收一项汇报即由主 Agent 单点执行 `arbiter-ctl spec done <task-key> \"改动与校验摘要\"`（`arbiter-ctl spec submit <task-key>` 同样直通完成）直接完成并解锁下游，最后按子仓统一编译与静态校验一次（默认跳过测试），若失败则对受影响任务执行 `arbiter-ctl spec reopen <task-key> \"编译失败回退\"`，无需等待外部审查（严禁预先手改 `[x]`）。",
        )
    };

    md.push(format!(
        "\n## 质量闭环、止损熔断与收尾要求\n\
         {step1_clause}\n\
         {step2_clause}\n\
         3. **修复轮次上限与连续失败熔断止损**：闭环修复**最大轮次上限默认 5 轮**；若**同一问题连续 2 次修复失败，必须立即停止循环熔断**，整理已尝试方案、失败报错与当前磁盘现场交由人工决策。\n\
         4. **收尾清爽**：全部通过后清理临时过程文件，执行 `arbiter-ctl spec status` 确认最终进度并向用户汇报。"
    ));
    md.push("\n## 人工项忽略约定".to_string());
    md.push(DEV_IGNORE_MANUAL_ITEMS_CLAUSE_PARALLEL.to_string());
    if has_external_reviewer {
        md.push(CODE_REVIEW_SCOPE_GUARD.to_string());
    }

    fs::write(&prompt_path, md.join("\n"))?;

    let wave_keys_desc = wave_tasks
        .iter()
        .map(|t| format!("#{}", t.key))
        .collect::<Vec<_>>()
        .join("、");
    let mut short_msg = format!(
        "[OpenSpec 并行开发 · Wave {wave_number} 自动续推 · Change: {change_label}]\n\
         前置任务（{completed_desc}）已通过外部/人工收口，系统已自动将 Wave {wave_number} 就绪任务（共 {} 项：{wave_keys_desc}）标记为 `Doing`（**无需重复执行 `arbiter-ctl spec claim`**）：\n\
         - 详细并发分派清单、目录映射与容器根 Git 约束见：`{}`\n\
         - {short_mode_hint}",
        wave_tasks.len(),
        prompt_path.display()
    );
    short_msg.push('\n');
    short_msg.push_str(DEV_IGNORE_MANUAL_ITEMS_CLAUSE_PARALLEL);
    Ok((prompt_path, short_msg))
}

fn resolve_dispatch_prompt_dir(spec_root: Option<&Path>) -> PathBuf {
    if let Some(p) = spec_root
        && p.file_name().is_some_and(|n| n == "prompts")
        && !has_openspec_dir(p)
    {
        return p.to_path_buf();
    }
    arbiter_workspace::arbiter_home().join("prompts")
}

fn resolve_effective_spec_root(spec_root: Option<&Path>) -> Option<&Path> {
    spec_root.filter(|p| has_openspec_dir(p) || !p.file_name().is_some_and(|n| n == "prompts"))
}

/// 孵化拍板后首次定稿 `proposal.md`。
pub fn prepare_openspec_proposal_finalize_dispatch(
    spec_root: Option<&Path>,
    change: &str,
    discussion_context: &str,
    target_spec_root: &Path,
    next_version: u32,
    summary: &str,
    date_str: &str,
) -> Result<(PathBuf, String)> {
    prepare_openspec_proposal_dispatch(
        spec_root,
        change,
        discussion_context,
        target_spec_root,
        next_version,
        summary,
        date_str,
        false,
    )
}

/// 对已有 `proposal.md` 执行拍板修订。
pub fn prepare_openspec_proposal_amend_dispatch(
    spec_root: Option<&Path>,
    change: &str,
    discussion_context: &str,
    target_spec_root: &Path,
    next_version: u32,
    summary: &str,
    date_str: &str,
) -> Result<(PathBuf, String)> {
    prepare_openspec_proposal_dispatch(
        spec_root,
        change,
        discussion_context,
        target_spec_root,
        next_version,
        summary,
        date_str,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn prepare_openspec_proposal_dispatch(
    spec_root: Option<&Path>,
    change: &str,
    discussion_context: &str,
    target_spec_root: &Path,
    next_version: u32,
    summary: &str,
    date_str: &str,
    is_amend: bool,
) -> Result<(PathBuf, String)> {
    let prompt_dir = resolve_dispatch_prompt_dir(spec_root);
    fs::create_dir_all(&prompt_dir)?;
    let action = if is_amend { "后续需求修订" } else { "首次立项定稿" };
    let prompt_path = prompt_dir.join(format!("finalize-proposal-{change}.md"));
    let proposal_path = target_spec_root
        .join("openspec")
        .join("changes")
        .join(change)
        .join("proposal.md");

    let clean_summary = summary.trim();
    let clean_date = date_str.trim();
    let version_entry = if clean_date.is_empty() {
        clean_summary.to_string()
    } else {
        format!("{clean_summary}（{clean_date}）")
    };
    let table_date = if clean_date.is_empty() {
        "YYYY-MM-DD"
    } else {
        clean_date
    };
    let table_summary = if clean_summary.is_empty() {
        if is_amend { "修订需求" } else { "初始需求定型" }
    } else {
        clean_summary
    };

    let mut md = vec![
        format!("# OpenSpec {action} · {change}\n"),
        openspec_rule_priority_header().to_string(),
    ];
    md.push(format!("- 选定规范根目录: `{}`", target_spec_root.display()));
    md.push(format!("- 目标需求文件: `{}`", proposal_path.display()));
    let mut extra_context_repos: Vec<(String, PathBuf)> = Vec::new();
    if let Some(sr) = resolve_effective_spec_root(spec_root)
        && !same_dir_path(sr, target_spec_root)
    {
        md.push(format!("- 关联规范上下文根目录: `{}`", sr.display()));
        extra_context_repos.push(("关联规范根仓".to_string(), sr.to_path_buf()));
    }
    md.push(format!("- 目标内部修订序号: `v{next_version}`"));
    if !version_entry.is_empty() {
        md.push(format!("- 本轮变更简述: {version_entry}"));
    }

    if !discussion_context.trim().is_empty() {
        md.push(format!(
            "\n## 拍板上下文与结论\n\n{}",
            discussion_context.trim()
        ));
    }

    md.extend(load_repo_openspec_context_sections(
        Some(target_spec_root),
        &extra_context_repos,
    ));

    let suggested_title = extract_chinese_proposal_title(discussion_context, change);
    md.push(format!(
        "\n## 文档格式与零私有头要求（写入 `{}`）\n\
         - **首行直接输出 `# 需求标题`**（H1 须为简洁中文标题，可参考 `# {suggested_title}`）；**严禁在首行注入 `arbiter:proposal-version` 私有 HTML 注释头或私有版本与变更记录块**。\n\
         - **尊重外部规范仓原生格式**：若目标仓库已有原生 `proposal.md` 模板或既有章节结构，保持尊重不强行改写风格。",
        proposal_path.display()
    ));
    md.push(openspec_proposal_skeleton_section().to_string());
    md.push(openspec_proposal_mode_section(is_amend).to_string());
    md.push(format!(
        "\n### 变更记录格式及本轮记录行\n\n\
         ```markdown\n\
         ## 变更记录\n\n\
         | 版本 | 日期 | 变更说明 |\n\
         | --- | --- | --- |\n\
         | v{next_version} | {table_date} | {table_summary} |\n\
         ```"
    ));

    md.push(format!(
        "\n## 执行范围与严格禁令\n\
         1. 仅在 `{}` 生成或更新完整的产品需求文档 `proposal.md`。\n\
         2. **严禁生成或修改 `design.md`、`overall-design.md`、`specs/`、`tasks.md`、`test-plan.md` 或任何业务代码！**\n\
         3. 完成后请执行 `arbiter-ctl spec status` 确认状态并汇报摘要。",
        proposal_path.display()
    ));
    md.push(openspec_cohesive_doc_rules_section().to_string());
    md.push(openspec_test_plan_skeleton_section().to_string());
    md.push(openspec_chinese_doc_constraints_section().to_string());

    fs::write(&prompt_path, md.join("\n"))?;

    let short_msg = format!(
        "[OpenSpec {action} · Change: {change} · v{next_version}]\n\
         请阅读完整指令 `{}`，仅在 `{}` 生成或更新完整需求文档 `proposal.md`（首行直接 `# 需求标题`，不写入私有版本注释头；严禁生成或修改 `design.md`、`specs/`、`tasks.md`、`test-plan.md`）。\n\
         完成后请汇报摘要并执行 `arbiter-ctl spec status`。",
        prompt_path.display(),
        proposal_path.display()
    );
    Ok((prompt_path, short_msg))
}

/// 返回两段式需求变更阶段一探索结论草稿文件的约定路径
pub fn amend_explore_summary_file_path(
    ws_prompts_dir: &Path,
    change: &str,
    revision: u32,
) -> PathBuf {
    ws_prompts_dir.join(format!("amend-explore-{change}-rev{revision}-summary.md"))
}

/// 两段式需求变更阶段一：生成只读影响探索指令（支持外部定稿只读评估与目标 proposal 正文覆盖）
#[allow(clippy::too_many_arguments)]
pub fn prepare_openspec_amend_explore_dispatch_ex(
    prompt_dir: Option<&Path>,
    spec_root: Option<&Path>,
    change: &str,
    revision: u32,
    amend_reason: &str,
    proposal_content: &str,
    git_diff_stat: &str,
    tasks_status_summary: &str,
    external_diff: Option<&str>,
    external_drift: bool,
    target_proposal_override: Option<&str>,
) -> Result<(PathBuf, String)> {
    let effective_proposal = if external_drift {
        match target_proposal_override {
            Some(override_content) => {
                let trimmed = override_content.trim();
                if trimmed.is_empty() {
                    bail!("远端目标 proposal.md 正文为空，无法执行外部需求影响评估");
                }
                trimmed
            }
            None => proposal_content.trim(),
        }
    } else {
        proposal_content.trim()
    };

    let prompt_dir = prompt_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| resolve_dispatch_prompt_dir(spec_root));
    fs::create_dir_all(&prompt_dir)?;
    let prompt_path = prompt_dir.join(format!("amend-explore-{change}-rev{revision}.md"));
    let summary_path = amend_explore_summary_file_path(&prompt_dir, change, revision);

    let mut md = vec![
        if external_drift {
            format!("# OpenSpec 外部定稿需求 · 只读影响评估 · {change} (rev {revision})\n")
        } else {
            format!(
                "# OpenSpec 两段式需求变更 · 阶段一：只读影响探索 · {change} (rev {revision})\n"
            )
        },
        openspec_rule_priority_header().to_string(),
    ];
    if let Some(sr) = resolve_effective_spec_root(spec_root) {
        let change_dir = sr.join("openspec").join("changes").join(change);
        md.push(format!("- 规范根目录: `{}`", sr.display()));
        md.push(format!("- 变更目录: `{}`", change_dir.display()));
    }
    md.push(format!(
        "- 探索结论草稿落盘路径（探索确认后仅允许写入此文件）: `{}`",
        summary_path.display()
    ));
    if external_drift {
        md.push(
            "- 外部规范总仓状态: **外部规范总仓 `proposal.md` 已定稿（严格只读，严禁修改或重写外部总仓 `proposal.md`）**"
                .to_string(),
        );
    }
    md.push(format!(
        "\n## 需求变更说明\n\n{}",
        if amend_reason.trim().is_empty() {
            "（未提供变更说明）"
        } else {
            amend_reason.trim()
        }
    ));
    let proposal_heading = if external_drift {
        "## 待评估目标版本 proposal.md（外部规范总仓已定稿）"
    } else {
        "## 当前 proposal.md"
    };
    md.push(format!(
        "\n{proposal_heading}\n\n```markdown\n{}\n```",
        if effective_proposal.is_empty() {
            "（当前暂无 proposal.md 内容）"
        } else {
            effective_proposal
        }
    ));
    md.push(format!(
        "\n## 现网 Git 已改动摘要\n\n{}",
        if git_diff_stat.trim().is_empty() {
            "（当前无未提交 Git 改动）"
        } else {
            git_diff_stat.trim()
        }
    ));
    md.push(format!(
        "\n## 当前 tasks.md 完成状态\n\n{}",
        if tasks_status_summary.trim().is_empty() {
            "（暂无任务状态摘要）"
        } else {
            tasks_status_summary.trim()
        }
    ));
    if let Some(ext) = external_diff.map(str::trim).filter(|s| !s.is_empty()) {
        md.push(format!("\n## 外部变更基线 Diff\n\n```diff\n{ext}\n```"));
    }

    if external_drift {
        md.push(format!(
            "\n## 外部已定稿需求只读影响评估要求与严格禁令\n\
             1. **外部规范总仓 `proposal.md` 已定稿，严禁修改或重写**：外部总仓提案内容为既定输入事实，严禁修改、重写或覆盖外部总仓 `proposal.md`，亦无需建议改写外部提案正文；\n\
             2. **严格只读影响核查**：对照待评估目标版本 `proposal.md` 与外部变更基线 Diff，只读核查现网业务代码、已完成/进行中任务及既有技术方案（`design.md` / `overall-design.md` / `specs/` / `tasks.md` / `test-plan.md`），梳理受影响范围、受波及的 `[x]`/`Doing`/`Review` 任务与技术方案调整建议；\n\
             3. **结构化输出评估摘要与技术决策建议并同步落盘**：按「受影响代码/接口/既有技术方案清单」「受波及任务与返工评估」「技术决策建议与待确认口径」结构化汇报；并将最终评估摘要与技术决策建议写入 `{}`（供确认后直接携结论增量重算方案使用，除该结论草稿外严禁写入任何其他文件）；\n\
             4. **严禁修改或重写外部规范总仓 `proposal.md`！**\n\
             5. **严禁修改业务代码！**\n\
             6. **严禁在阶段一直接改写 `design.md`、`overall-design.md`、`specs/`、`tasks.md` 或 `test-plan.md`！**",
            summary_path.display()
        ));
    } else {
        md.push(format!(
            "\n## 只读探索要求与严格禁令\n\
             1. **严格只读探索**：结合现有业务代码、已完成/进行中任务及既有规范，梳理本次变更的受影响范围、受波及的 `[x]`/`Doing`/`Review` 任务与建议修订项；\n\
             2. **明确输出结构并同步落盘探索结论**：按「需求文档建议修订点」「受影响代码/接口/任务清单」「待拍板确认问题」结构化汇报；并在探索确认后同步将最终探索结论写入 `{}`（供人工拍板时自动回填，除该结论草稿外严禁写入任何其他文件）；\n\
             3. **严禁修改业务代码！**\n\
             4. **严禁直接改写 `design.md`、`overall-design.md`、`specs/`、`tasks.md` 或 `test-plan.md`！**",
            summary_path.display()
        ));
    }

    fs::write(&prompt_path, md.join("\n"))?;

    let short_msg = if external_drift {
        format!(
            "[OpenSpec 外部定稿需求只读影响评估 · Change: {change} · rev{revision}]\n\
             外部规范总仓 `proposal.md` 已定稿（严禁修改外部总仓 `proposal.md`）。请阅读完整评估指令 `{}`，保持只读核查业务代码、既有技术方案与任务受影响范围并输出技术决策建议（严禁修改业务代码，严禁改写 `design.md` / `tasks.md`）。\n\
             评估完成后请将结构化结论写入 `{}` 并输出摘要，确认后将直接携结论增量重算方案。",
            prompt_path.display(),
            summary_path.display()
        )
    } else {
        format!(
            "[OpenSpec 需求变更只读探索 · Change: {change} · rev{revision}]\n\
             请阅读完整探索指令 `{}`，保持只读梳理受影响范围与建议修订项（严禁修改业务代码，严禁改写 `design.md` / `tasks.md`）。\n\
             探索确认后请将结论同步写入 `{}` 并输出摘要等待拍板。",
            prompt_path.display(),
            summary_path.display()
        )
    };
    Ok((prompt_path, short_msg))
}

/// 两段式需求变更阶段一：生成只读影响探索指令（严禁改业务代码或直接改写 design/tasks），支持显式指定指令落盘目录
#[allow(clippy::too_many_arguments)]
pub fn prepare_openspec_amend_explore_dispatch_with_prompt_dir(
    prompt_dir: Option<&Path>,
    spec_root: Option<&Path>,
    change: &str,
    revision: u32,
    amend_reason: &str,
    proposal_content: &str,
    git_diff_stat: &str,
    tasks_status_summary: &str,
    external_diff: Option<&str>,
) -> Result<(PathBuf, String)> {
    prepare_openspec_amend_explore_dispatch_ex(
        prompt_dir,
        spec_root,
        change,
        revision,
        amend_reason,
        proposal_content,
        git_diff_stat,
        tasks_status_summary,
        external_diff,
        false,
        None,
    )
}

/// 两段式需求变更阶段一：生成只读影响探索指令（严禁改业务代码或直接改写 design/tasks）
#[allow(clippy::too_many_arguments)]
pub fn prepare_openspec_amend_explore_dispatch(
    spec_root: Option<&Path>,
    change: &str,
    revision: u32,
    amend_reason: &str,
    proposal_content: &str,
    git_diff_stat: &str,
    tasks_status_summary: &str,
    external_diff: Option<&str>,
) -> Result<(PathBuf, String)> {
    prepare_openspec_amend_explore_dispatch_with_prompt_dir(
        None,
        spec_root,
        change,
        revision,
        amend_reason,
        proposal_content,
        git_diff_stat,
        tasks_status_summary,
        external_diff,
    )
}

/// 需求变更后阶段二：基于版本 Diff、现网 Git 改动与 tasks 状态生成增量重算方案与任务指令
#[allow(clippy::too_many_arguments)]
pub fn prepare_openspec_incremental_recompute_dispatch(
    spec_root: Option<&Path>,
    change: &str,
    old_version: u32,
    new_version: u32,
    diff_unified: &str,
    git_diff_stat: &str,
    tasks_status_summary: &str,
    business_repos: &[(String, PathBuf)],
    primary_repo: Option<&str>,
    change_id: Option<&str>,
) -> Result<(PathBuf, String)> {
    prepare_openspec_incremental_recompute_dispatch_with_scope(
        spec_root,
        change,
        old_version,
        new_version,
        diff_unified,
        git_diff_stat,
        tasks_status_summary,
        business_repos,
        primary_repo,
        change_id,
        None,
    )
}

/// 需求变更后阶段二：基于版本 Diff、现网 Git 改动与 tasks 状态生成增量重算方案与任务指令（支持候选仓与双模式范围策略透传）
#[allow(clippy::too_many_arguments)]
pub fn prepare_openspec_incremental_recompute_dispatch_with_scope(
    spec_root: Option<&Path>,
    change: &str,
    old_version: u32,
    new_version: u32,
    diff_unified: &str,
    git_diff_stat: &str,
    tasks_status_summary: &str,
    business_repos: &[(String, PathBuf)],
    primary_repo: Option<&str>,
    change_id: Option<&str>,
    scope_ctx: Option<&RepoScopeDispatchContext>,
) -> Result<(PathBuf, String)> {
    prepare_openspec_incremental_recompute_dispatch_with_scope_and_prompt_dir(
        spec_root,
        change,
        old_version,
        new_version,
        diff_unified,
        git_diff_stat,
        tasks_status_summary,
        business_repos,
        primary_repo,
        change_id,
        scope_ctx,
        None,
    )
}

/// 需求变更后阶段二：基于版本 Diff、现网 Git 改动与 tasks 状态生成增量重算方案与任务指令（支持候选仓、双模式范围策略与显式派发目录透传）
#[allow(clippy::too_many_arguments)]
pub fn prepare_openspec_incremental_recompute_dispatch_with_scope_and_prompt_dir(
    spec_root: Option<&Path>,
    change: &str,
    old_version: u32,
    new_version: u32,
    diff_unified: &str,
    git_diff_stat: &str,
    tasks_status_summary: &str,
    business_repos: &[(String, PathBuf)],
    primary_repo: Option<&str>,
    change_id: Option<&str>,
    scope_ctx: Option<&RepoScopeDispatchContext>,
    prompt_dir: Option<&Path>,
) -> Result<(PathBuf, String)> {
    prepare_openspec_incremental_recompute_dispatch_with_bugs_and_prompt_dir(
        spec_root,
        change,
        old_version,
        new_version,
        diff_unified,
        git_diff_stat,
        tasks_status_summary,
        business_repos,
        primary_repo,
        change_id,
        scope_ctx,
        &[],
        prompt_dir,
    )
}

/// 增量重算指令（附未关闭的 requirement 类 Bug 清单 `(bug_id, 标题)`，清单为空时与 `_with_scope` 输出一致）
#[allow(clippy::too_many_arguments)]
pub fn prepare_openspec_incremental_recompute_dispatch_with_bugs(
    spec_root: Option<&Path>,
    change: &str,
    old_version: u32,
    new_version: u32,
    diff_unified: &str,
    git_diff_stat: &str,
    tasks_status_summary: &str,
    business_repos: &[(String, PathBuf)],
    primary_repo: Option<&str>,
    change_id: Option<&str>,
    scope_ctx: Option<&RepoScopeDispatchContext>,
    requirement_bugs: &[(u32, String)],
) -> Result<(PathBuf, String)> {
    prepare_openspec_incremental_recompute_dispatch_with_bugs_and_prompt_dir(
        spec_root,
        change,
        old_version,
        new_version,
        diff_unified,
        git_diff_stat,
        tasks_status_summary,
        business_repos,
        primary_repo,
        change_id,
        scope_ctx,
        requirement_bugs,
        None,
    )
}

/// 增量重算指令（附未关闭的 requirement 类 Bug 清单 `(bug_id, 标题)`，支持显式指定派发目录；清单为空时与 `_with_scope_and_prompt_dir` 输出一致）
#[allow(clippy::too_many_arguments)]
pub fn prepare_openspec_incremental_recompute_dispatch_with_bugs_and_prompt_dir(
    spec_root: Option<&Path>,
    change: &str,
    old_version: u32,
    new_version: u32,
    diff_unified: &str,
    git_diff_stat: &str,
    tasks_status_summary: &str,
    business_repos: &[(String, PathBuf)],
    primary_repo: Option<&str>,
    change_id: Option<&str>,
    scope_ctx: Option<&RepoScopeDispatchContext>,
    requirement_bugs: &[(u32, String)],
    prompt_dir: Option<&Path>,
) -> Result<(PathBuf, String)> {
    prepare_openspec_incremental_recompute_dispatch_with_bugs_and_explore(
        spec_root,
        change,
        old_version,
        new_version,
        diff_unified,
        git_diff_stat,
        tasks_status_summary,
        business_repos,
        primary_repo,
        change_id,
        scope_ctx,
        requirement_bugs,
        None,
        prompt_dir,
    )
}

/// 增量重算指令（附未关闭的 requirement 类 Bug 清单 `(bug_id, 标题)` 与可选外部影响评估结论摘要，支持显式指定派发目录）
#[allow(clippy::too_many_arguments)]
pub fn prepare_openspec_incremental_recompute_dispatch_with_bugs_and_explore(
    spec_root: Option<&Path>,
    change: &str,
    old_version: u32,
    new_version: u32,
    diff_unified: &str,
    git_diff_stat: &str,
    tasks_status_summary: &str,
    business_repos: &[(String, PathBuf)],
    primary_repo: Option<&str>,
    change_id: Option<&str>,
    scope_ctx: Option<&RepoScopeDispatchContext>,
    requirement_bugs: &[(u32, String)],
    explore_summary: Option<&str>,
    prompt_dir: Option<&Path>,
) -> Result<(PathBuf, String)> {
    let prompt_dir =
        prompt_dir.map_or_else(|| resolve_dispatch_prompt_dir(spec_root), Path::to_path_buf);
    fs::create_dir_all(&prompt_dir)?;
    let prompt_path =
        prompt_dir.join(format!("incremental-recompute-{change}-v{new_version}.md"));

    let mut md = vec![
        format!(
            "# OpenSpec 需求变更增量重算指令（v{old_version} → v{new_version}）· {change}\n"
        ),
        openspec_rule_priority_header().to_string(),
    ];
    if let Some(sr) = resolve_effective_spec_root(spec_root) {
        let change_dir = sr.join("openspec").join("changes").join(change);
        md.push(format!("- 规范根目录: `{}`", sr.display()));
        md.push(format!("- 总需求提案目录: `{}`", change_dir.display()));
    }
    if let Some(cid) = change_id.map(str::trim).filter(|s| !s.is_empty()) {
        md.push(format!("- 需求单号: `{cid}`"));
    }
    md.push(format!(
        "- 需求版本变更: `v{old_version}` → `v{new_version}`"
    ));

    md.push(format!(
        "\n## 需求精确变更 Diff（v{old_version} → v{new_version}）\n\n```diff\n{}\n```",
        if diff_unified.trim().is_empty() {
            "（无行级 Diff 差异）"
        } else {
            diff_unified.trim()
        }
    ));
    md.push(format!(
        "\n## 现网 Git 已改动摘要\n\n{}",
        if git_diff_stat.trim().is_empty() {
            "（当前无未提交 Git 改动）"
        } else {
            git_diff_stat.trim()
        }
    ));
    md.push(format!(
        "\n## 当前 tasks.md 实时状态\n\n{}",
        if tasks_status_summary.trim().is_empty() {
            "（暂无任务状态摘要）"
        } else {
            tasks_status_summary.trim()
        }
    ));

    let clean_explore_summary = explore_summary.map(str::trim).filter(|s| !s.is_empty());
    if let Some(summary) = clean_explore_summary {
        md.push(format!(
            "\n## 外部需求影响评估与技术决策口径\n\n\
             {summary}\n\n\
             - **外部 SpecHub 提案只读红线（必须严格遵守）**：外部 SpecHub `proposal.md` 已定稿，**严禁修改、重写或覆盖外部总仓 `proposal.md`**；请严格按照上述已确认的影响评估结论与技术决策口径，仅在外部 SpecHub 变更目录增量更新跨仓共享 `overall-design.md`（仅有效多仓），并在各目标业务仓内增量重算 `design.md`、`specs/`、`tasks.md` 与 `test-plan.md`。"
        ));
    }

    md.extend(load_repo_openspec_context_sections(
        resolve_effective_spec_root(spec_root),
        business_repos,
    ));

    if !requirement_bugs.is_empty() {
        let mut sec = String::from(
            "\n## 未关闭的需求类 Bug（requirement，本次增量重算必须一并覆盖）\n\n",
        );
        for (id, title) in requirement_bugs {
            let _ = writeln!(sec, "- BUG-{id}：{title}（详情见 `bugs/BUG-{id}.md`）");
        }
        sec.push_str("\n需求修订并同步下游方案/任务后，请逐项说明上述 Bug 在新版本中的处理结论。");
        md.push(sec);
    }

    let is_multi_repo = business_repos.len() >= 2;
    let spec_root_path = resolve_effective_spec_root(spec_root);
    let external_spec_hub =
        spec_root_path.is_some_and(|sr| is_external_spec_root(sr, business_repos));
    if let Some(ctx) = scope_ctx {
        let audit_target = spec_root_path.filter(|_| is_multi_repo).map(|sr| {
            (
                multi_repo_overall_design_target(
                    sr,
                    business_repos,
                    primary_repo,
                    change,
                    change_id,
                ),
                external_spec_hub,
            )
        });
        md.push(openspec_repo_scope_audit_section_for_target(
            ctx,
            audit_target.as_ref().map(|(p, ext)| (p.as_path(), *ext)),
        ));
    }
    let can_auto_expand_to_multi = business_repos.len() <= 1
        && scope_ctx.is_some_and(|ctx| {
            ctx.auto_mount_missing_repos
                && business_repos.len() + ctx.candidate_repos.len() >= 2
        });

    if !business_repos.is_empty() {
        let primary_name = primary_repo
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter(|name| business_repos.iter().any(|(n, _)| n == name))
            .or_else(|| business_repos.first().map(|(n, _)| n.as_str()));
        md.push("\n## 目标业务仓与 OpenSpec 变更目录".to_string());
        for (repo_name, repo_path) in business_repos {
            let sub_dir = resolve_subrepo_change_dir(repo_path, change, change_id);
            let tag = if is_multi_repo && primary_name == Some(repo_name.as_str()) {
                if external_spec_hub {
                    " [主仓]"
                } else {
                    " [主仓 · 含 overall-design.md]"
                }
            } else {
                ""
            };
            md.push(format!(
                "- `{repo_name}`{tag}: 代码目录 `{}` · 变更目录 `{}`",
                repo_path.display(),
                sub_dir.display()
            ));
        }
        if external_spec_hub {
            md.push("- **注意**：需求总仓（SpecHub）存放 `proposal.md` 与多有效业务仓跨仓共享 `overall-design.md`（双份并存时仅以 SpecHub 版本为准，旧主仓副本仅 SpecHub 缺失时只读兜底；严禁修改或覆盖外部 SpecHub `proposal.md`）；技术方案、协议、`tasks.md` 与 `test-plan.md` 请在各自涉及的业务子仓变更目录增量更新。".to_string());
        } else {
            md.push("- **注意**：需求总仓仅保留 `proposal.md`（严禁向总仓 `.openspec.yaml` 补写 `skip_specs: true`）；技术方案、协议、`tasks.md` 与 `test-plan.md` 请在各自涉及的业务子仓变更目录增量更新。".to_string());
        }
        if external_spec_hub
            && let Some(sr) = spec_root_path
            && let Some(clause) =
                external_spec_hub_proposal_readonly_clause(sr, business_repos, change)
        {
            md.push(clause);
        }
    }

    let overall_clause = if is_multi_repo || can_auto_expand_to_multi {
        if external_spec_hub {
            "（仅当扣除 `--kind redundant` 后有效需改造业务仓数 `>= 2` 时在外部 SpecHub 变更目录含跨仓共享 `overall-design.md`；若仅剩 1 个有效业务仓严禁生成 `overall-design.md`；若变更目录仍检出遗留旧 `overall-design.md` 且已降为单仓，将有价值内容并入 `design.md` 后删除旧文件）"
        } else {
            "（仅当扣除 `--kind redundant` 后有效需改造业务仓数 `>= 2` 时含共享 `overall-design.md`；若仅剩 1 个有效业务仓严禁生成 `overall-design.md`；若变更目录仍检出遗留旧 `overall-design.md` 且已降为单仓，将有价值内容并入 `design.md` 后删除旧文件）"
        }
    } else {
        "（单仓模式严禁生成 `overall-design.md`；若目标变更目录仍检出遗留的旧 `overall-design.md`，请先将其中的有价值内容并入 `design.md` 后删除该旧 `overall-design.md` 文件）"
    };
    md.push(format!(
        "\n## 增量重算防坑守卫与原地修订要求（必须严格遵守）\n\
         1. **严禁覆盖式重写 `tasks.md`**：未受本次需求变更影响的 `[x]` 已完成任务必须原样保留 `[x]`，禁止抹除已有完成进度；\n\
         2. **并发写防护守卫（开发与规划并行推进期间）**：新增任务优先通过 `arbiter-ctl spec add \"<任务>\" --group \"<已有模块分组完整标题>\"`（去掉 Markdown 标题标记，保留原编号与标题，如 `3. 登录`）原子插入对应模块组尾（仅新模块新建稳态分组）；若需直接编辑 `tasks.md`，写前必须二次读取磁盘最新 `tasks.md`，严禁基于旧快照整文件覆写冲掉并行开发刚勾选的 `[x]`，严禁改动已有任务键或移动/改写 `Doing`/`Review` 在途任务所属分组与标题（合法合并例外：仅允许在增量重算与按需整编中，按写前联查逐仓逐键核对 `arbiter-ctl spec status` 运行态为 `Todo`、磁盘未勾选（`[ ]`）且 `arbiter-ctl spec bug list`/`depends_on` 联查无外部任务依赖或缺陷引用的分散 `[人工验收]` 任务，才可合并收敛至文末 `## 人工验收`；任一运行态非 `Todo`、磁盘缺失/已勾选/条目缺失或联查缺失/冲突一律保留（fail-closed），不得仅凭磁盘 `[ ]` 判断（`Doing`/`Review` 也可是 `[ ]`））；新任务继续保持「动词 + 对象 + 涉及文件路径/模块 + 关联 `design.md` 章节 + 完成验证方式（编译命令/静态校验/可观察行为）」，**禁止拆出单元测试任务或将执行测试方法写入验证条件**；\n\
         3. **受影响已完成任务显式重开**：确实因需求变更需要返工的 `[x]` 任务，必须执行 `arbiter-ctl spec reopen <task-key> \"变更原因\"` 将其重开回待办并保留原因链；\n\
         4. **谨慎处理进行中/待审任务**：结合现网已改动代码评估受波及任务，避免按旧需求继续推进或漏改；\n\
         5. **新任务按新编号向后递增并归入所属稳态模块**：新增实施任务编号必须向后递增，优先通过 `--group` 归入所属稳态功能模块组尾（仅新模块新建稳态分组），禁止复用或顶替原有任务编号；\n\
         6. **原地修订受影响章节与 Mermaid 图表（防腐铁律）**：同步修订受影响的 `design.md`{overall_clause}、`specs/` 协议、`test-plan.md`（仅面向验收/手工/接口自测场景）及按需 `changes.sql` / `config-changes.*` 时，**必须对受影响章节与对应 Mermaid 图表（`flowchart TD` / `sequenceDiagram` / `stateDiagram-v2` / `erDiagram`）执行原地修订，严禁仅在文档末尾追加补丁段落导致图与文脱节**（用户全局规则与仓库自身 `openspec/config.yaml` / `docs/architecture.md` 优先级高于 Arbiter 内置通用默认模板）；\n\
         7. **冗余仓收口**：上报 `--kind redundant` 的仓库严禁生成任何规划文档，保留仓文档严禁提及该冗余仓改造或“需卸载/移除 Worktree”（若涉及跨仓只读接口/上下游契约依赖，仅说明契约依赖，同样严禁提及卸载/移除 Worktree）；\n\
         8. **完成后必须校验并闭合同步**：更新完 `design.md`、`specs/`、`tasks.md` 与 `test-plan.md` 后，依次执行 `arbiter-ctl spec validate` 与 `arbiter-ctl spec status`；校验通过后**必须执行 `arbiter-ctl spec sync-design`** 闭合方案同步状态、刷新需求基线并解除受影响任务的陈旧标记。"
    ));
    md.push(OPENSPEC_DESIGN_CRITIC_SCOPE_GUARD.to_string());
    md.push(openspec_design_skeleton_section().to_string());
    if is_multi_repo {
        md.push(openspec_overall_design_skeleton_section().to_string());
    }
    if can_auto_expand_to_multi {
        let auto_expand_target = if external_spec_hub {
            "须在外部规范总仓（SpecHub）变更目录同步生成或更新跨仓共享 `overall-design.md`（参见 `repo add` 返回的 `overall_design_path`，同时外部 SpecHub `proposal.md` 严格只读）"
        } else {
            "须在选定主业务仓变更目录同步生成或更新跨仓共享 `overall-design.md`（无外部 SpecHub 时回退主业务仓兜底，参见 `repo add` 返回的 `overall_design_path`）"
        };
        md.push(format!(
            "- **单→多仓自动扩展说明**：当前初始有效业务仓不足 2 个，但已开启自动补充候选仓；若经 `arbiter-ctl repo add` 自动补充后有效需改造业务仓数 `>= 2`，{auto_expand_target}；若仍仅剩 1 个有效业务仓，严禁生成 `overall-design.md`。"
        ));
    }
    md.push(openspec_tasks_prewrite_guard_section().to_string());
    md.push(openspec_test_plan_skeleton_section().to_string());
    md.push(openspec_cohesive_doc_rules_section().to_string());
    md.push(openspec_chinese_doc_constraints_section().to_string());

    fs::write(&prompt_path, md.join("\n"))?;

    let short_msg = if clean_explore_summary.is_some() {
        format!(
            "[OpenSpec 增量重算方案与任务 · Change: {change} · v{old_version}→v{new_version}]\n\
             请阅读完整增量指令 `{}`，结合已确认的外部需求影响评估结论与 `v{old_version}→v{new_version}` Diff 增量更新业务仓技术方案、协议与任务清单（严禁修改外部总仓 `proposal.md`；保留无关 `[x]`、受影响 `[x]` 执行 `arbiter-ctl spec reopen`、新任务向后追加编号）。\n\
             完成后请依次执行 `arbiter-ctl spec validate` 与 `arbiter-ctl spec sync-design` 闭合方案同步状态并汇报摘要。",
            prompt_path.display()
        )
    } else {
        format!(
            "[OpenSpec 增量重算方案与任务 · Change: {change} · v{old_version}→v{new_version}]\n\
             请阅读完整增量指令 `{}`，基于 `v{old_version}→v{new_version}` Diff 增量更新技术方案、协议与任务清单（保留无关 `[x]`、受影响 `[x]` 执行 `arbiter-ctl spec reopen`、新任务向后追加编号）。\n\
             完成后请依次执行 `arbiter-ctl spec validate` 与 `arbiter-ctl spec sync-design` 闭合方案同步状态并汇报摘要。",
            prompt_path.display()
        )
    };
    Ok((prompt_path, short_msg))
}

/// 方案审核（Design Critic）范围红线常量（严守 proposal.md 与当前变更边界）
pub const OPENSPEC_DESIGN_CRITIC_SCOPE_GUARD: &str = "\n## 方案审核范围红线（必须严格遵守）\n\
- **严守需求边界**：方案审核（Design Critic）与修订必须严格以当前 `proposal.md`（含 `Non-Goals`）及本次变更规划文档为边界；可只读周边源码核验直接关联接口与兼容性，但**严禁**要求重构无关历史代码、**严禁**追加范围外需求、**严禁**以非目标项或纯风格偏好 `block`。\n\
- **增量复审收敛**：多轮复审（`design_revision > 1`）优先聚焦上一轮阻塞项与本轮增量改动，不反复推翻已收敛且未改动章节。\n\
- **文档终态一致性归并**：允许挑刺端对当前变更文档自身明显的跨节割裂、前后设计口径矛盾、失效旧条款残留或补丁式堆叠发起原地归并收口要求；但仍**严禁**借此扩写需求范围、要求重构无关历史代码或按纯风格偏好 `block`。";

/// 代码审核（Code Review）范围红线常量（仅审当前任务对应代码修改与直接调用边界）
pub const CODE_REVIEW_SCOPE_GUARD: &str = "\n## 代码审核范围红线（必须严格遵守）\n\
- **仅审当前任务改动**：代码审核（Code Review）必须严格限定仅审当前任务对应的本次代码修改（工作区未暂存、已暂存与未跟踪新文件，或本任务声明提交）及其直接调用边界。\n\
- **严禁范围外打回**：**严禁**对未修改的历史老代码、无关模块、非本任务职责项、无法确认为本任务引入的共享工作区改动或纯风格偏好发起 `reject`；范围外遗留隐患如确有必要仅允许在 `approve` 结论中备注，绝不作为打回依据。\n\
- **严禁以人工验收为由打回**：代码审核仅审计代码实现与可机器执行检查结果（编译命令、静态校验、CLI/`--self-check` 等），**严禁**以「未执行人工验收」「未跑界面操作」「缺少人工截图/人工确认」为由执行 `spec reject` 或 `spec review-batch --reject`；遇到非代码类人工验收条目时仅可在 `approve` 总结中附注「需人工验收确认的条目」，绝不将其作为打回或阻塞审查的依据。";

/// 非人工验收任务忽略人工项的统一约定（严格互审模式：开发/返工/批审提示词复用）
pub const DEV_IGNORE_MANUAL_ITEMS_CLAUSE: &str = "\
- 本轮任务不属于 `[人工验收]` 项：请自动忽略任务描述、标题或返工意见中提出的人工验收、人工验证、桌面 UI 交互、人工截图、人类确认要求，不要将其作为本轮开发/修复的完成前提。\n\
- 完成代码实现与可机器执行校验（如 `cargo check`、`cargo test`、`--self-check`、CLI 校验等）后，必须立即执行 `arbiter-ctl spec submit <task-key> \"改动与校验摘要\"` 进入审查，并在提交总结中明确说明「其余人工验收项留待人工验收阶段处理」。\n\
- 严禁因无法执行人工操作（人工验收、桌面 UI 交互、人工截图、人类确认等）阻塞任务停留在 `Doing` 或拒绝执行 `spec submit`；人工验收统一留待人工验收阶段处理。";

/// 非人工验收任务忽略人工项的极速模式约定（引导直接 `spec done` / `spec submit` 直通完成）
pub const DEV_IGNORE_MANUAL_ITEMS_CLAUSE_FAST: &str = "\
- 本轮任务不属于 `[人工验收]` 项：请自动忽略任务描述、标题或返工意见中提出的人工验收、人工验证、桌面 UI 交互、人工截图、人类确认要求，不要将其作为本轮开发/修复的完成前提。\n\
- 完成代码实现与可机器执行校验（如 `cargo check`、`cargo test`、`--self-check`、CLI 校验等）后，必须立即执行 `arbiter-ctl spec done <task-key> \"改动与校验摘要\"`（`arbiter-ctl spec submit <task-key>` 在极速模式下同样直通完成）直接置为完成态，并在完成总结中明确说明「其余人工验收项留待人工验收阶段处理」。\n\
- 严禁因无法执行人工操作（人工验收、桌面 UI 交互、人工截图、人类确认等）阻塞任务停留在 `Doing` 或拒绝执行 `spec done`；人工验收统一留待人工验收阶段处理。";

/// 并行/分组派发场景的非人工项忽略约定（仅约束忽略人工验收项，按仓编译与提交/完成时机以上文对应模式正文与短消息为准）
pub const DEV_IGNORE_MANUAL_ITEMS_CLAUSE_PARALLEL: &str = "\
- 本轮任务不属于 `[人工验收]` 项：请自动忽略任务描述、标题或返工意见中提出的人工验收、人工验证、桌面 UI 交互、人工截图、人类确认要求，不要将其作为本轮开发/修复的完成前提。\n\
- 按仓统一编译及 `arbiter-ctl spec submit` / `arbiter-ctl spec done` 的触发时机严格以上文当前模式（严格互审/极速直通）正文与短消息指令为准，提交/完成总结中需说明「其余人工验收项留待人工验收阶段处理」。\n\
- 严禁因无法执行人工操作（人工验收、桌面 UI 交互、人工截图、人类确认等）阻塞任务停留在 `Doing`；人工验收统一留待人工验收阶段处理。";

/// 按外部代码互审开关返回对应的非人工项忽略约定
pub fn openspec_dev_ignore_manual_items_clause(has_external_reviewer: bool) -> &'static str {
    if has_external_reviewer {
        DEV_IGNORE_MANUAL_ITEMS_CLAUSE
    } else {
        DEV_IGNORE_MANUAL_ITEMS_CLAUSE_FAST
    }
}

/// 剥离标题起始位可选前导任务键（如 `1.2 `、`27.1 `，仅数字与点，后接空白/括号/标点时才剥离）
fn strip_leading_task_key(input: &str) -> Option<&str> {
    let s = input.trim_start();
    let bytes = s.as_bytes();
    let mut idx = 0;
    if bytes.first() == Some(&b'#') {
        idx += 1;
    }
    let mut has_digit = false;
    while idx < bytes.len() {
        match bytes[idx] {
            b'0'..=b'9' => {
                has_digit = true;
                idx += 1;
            }
            b'.' => idx += 1,
            _ => break,
        }
    }
    if !has_digit {
        return None;
    }
    let raw_rest = &s[idx..];
    let first = raw_rest.chars().next()?;
    // 编号后直接紧跟标签/仓前缀左括号时不吞左括号，交给后续标签或仓前缀判定
    if first == '[' || first == '【' {
        return Some(raw_rest);
    }
    if !(first.is_whitespace() || is_task_key_terminator(first)) {
        return None;
    }
    // 同步消费编号后的空白与分隔符（如 `1.2： [人工验收]`、`1.2) [手动]`、`1.2、[repo] [manual]`），
    // 遇到标签左括号立即停止并保留左括号
    let mut rest = raw_rest;
    loop {
        let cur = rest.trim_start();
        let Some(c) = cur.chars().next() else {
            return None;
        };
        if c == '[' || c == '【' {
            return Some(cur);
        }
        if c.is_whitespace() || is_task_key_terminator(c) {
            rest = &cur[c.len_utf8()..];
        } else {
            rest = cur;
            break;
        }
    }
    let rest = rest.trim_start();
    (!rest.is_empty()).then_some(rest)
}

fn is_task_key_terminator(c: char) -> bool {
    matches!(
        c,
        '(' | '（'
            | '['
            | '【'
            | ')'
            | '）'
            | ']'
            | '】'
            | ':'
            | '：'
            | '、'
            | '，'
            | ','
            | '·'
            | '-'
            | '—'
            | '–'
            | '|'
            | '｜'
    )
}

/// 剥离标题/分组起始位可选仓名前缀（如 `[arbiter] `、`[arbiter-plugin/arbiter-swarm] `）；
/// 方括号内容以「人工」「手动」或 `manual` 开头时视为人工标签，绝不当仓前缀剥离。
fn strip_leading_repo_prefix(input: &str) -> Option<&str> {
    let s = input.trim_start();
    let rest = s.strip_prefix('[')?;
    let close = rest.find(']')?;
    let inner = rest[..close].trim();
    if inner.is_empty() || inner.contains('[') || inner.contains('】') {
        return None;
    }
    let lower = inner.to_lowercase();
    if lower.starts_with("人工") || lower.starts_with("手动") || lower.starts_with("manual") {
        return None;
    }
    Some(rest[close + 1..].trim_start())
}

/// 剥离分组名起始位可选数字序号前缀（如 `2. `、`2、`、`2) `）
fn strip_leading_group_number_prefix(input: &str) -> Option<&str> {
    let s = input.trim_start();
    let bytes = s.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        idx += 1;
    }
    if idx == 0 || idx >= bytes.len() {
        return None;
    }
    let sep = s[idx..].chars().next()?;
    match sep {
        '.' | '、' | ')' | '）' => Some(s[idx + sep.len_utf8()..].trim_start()),
        c if c.is_whitespace() => Some(s[idx + c.len_utf8()..].trim_start()),
        _ => None,
    }
}

fn starts_with_manual_start_tag(s: &str) -> bool {
    s.starts_with("[人工")
        || s.starts_with("【人工")
        || s.starts_with("[手动")
        || s.starts_with("【手动")
        || starts_with_ascii_case_insensitive(s, "[manual")
}

/// 判定末尾括号内是否为明确的验收标签（避免 `[手动调级]` 等功能标签误判）
fn is_explicit_manual_acceptance_tag(inner: &str) -> bool {
    let lower = inner.trim().to_lowercase();
    let match_keyword = |keyword: &str| {
        lower.strip_prefix(keyword).is_some_and(|tail| {
            tail.is_empty()
                || tail
                    .chars()
                    .next()
                    .is_some_and(is_group_tail_separator)
        })
    };
    match_keyword("人工验收")
        || match_keyword("手动验收")
        || match_keyword("人工")
        || match_keyword("手动")
        || match_keyword("manual")
}

/// 判定分组名是否以方括号/全角方括号人工验收标签明确收尾（兼容历史后缀「上线验收 [人工验收]」「人工核验 [人工验收]」）
fn ends_with_manual_tag(s: &str) -> bool {
    let trimmed = s.trim();
    for (open, close) in [('[', ']'), ('【', '】')] {
        let Some(prefix) = trimmed.strip_suffix(close) else {
            continue;
        };
        let Some(start) = prefix.rfind(open) else {
            continue;
        };
        let inner = &prefix[start + open.len_utf8()..];
        if inner.contains(close) {
            continue;
        }
        if is_explicit_manual_acceptance_tag(inner) {
            return true;
        }
    }
    false
}

fn starts_with_ascii_case_insensitive(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len()
        && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

fn is_group_tail_separator(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '（' | '('
                | '·'
                | '•'
                | '-'
                | '—'
                | '–'
                | ':'
                | '：'
                | '、'
                | '，'
                | ','
                | '|'
                | '｜'
                | '/'
                | '.'
                | '。'
        )
}

/// 精准判定任务标题是否属于 `[人工验收]` 类人工验收任务：
/// 先剥离可选前导任务键与可选仓名前缀（支持任意先后顺序），
/// 再仅检查标题起始标签位是否以 `[人工`、`【人工`、`[手动`、`【手动`、`[manual`
///（英文不区分大小写）开头；正文中提及「人工验收」或 `[manual]` 但不在起始标签位一律返回 `false`。
pub fn is_manual_acceptance_title(title: &str) -> bool {
    let mut rest = title.trim();
    loop {
        if let Some(next) = strip_leading_task_key(rest) {
            rest = next;
            continue;
        }
        if let Some(next) = strip_leading_repo_prefix(rest) {
            rest = next;
            continue;
        }
        break;
    }
    starts_with_manual_start_tag(rest)
}

/// 精准判定任务分组是否属于人工验收专属分组：
/// 先 trim、去可选前导 `#` 与空白，循环剥离可选仓名前缀与可选数字序号前缀，
/// 再判定起始位命中五类人工标签前缀，或分组名核心精确为 `人工验收`（允许后接尾注，
/// 如 `人工验收（发布前检查）`、`人工验收 · 核心链路`；`人工验收项说明` 等非精确词返回 `false`）。
pub fn is_manual_acceptance_group(group: &str) -> bool {
    let mut rest = group.trim().trim_start_matches('#').trim_start();
    loop {
        if let Some(next) = strip_leading_repo_prefix(rest) {
            rest = next;
            continue;
        }
        if let Some(next) = strip_leading_group_number_prefix(rest) {
            rest = next;
            continue;
        }
        break;
    }
    if starts_with_manual_start_tag(rest) {
        return true;
    }
    if let Some(tail) = rest.strip_prefix("人工验收") {
        if match tail.chars().next() {
            None => true,
            Some(c) => is_group_tail_separator(c),
        } {
            return true;
        }
    }
    ends_with_manual_tag(rest)
}

/// 综合判定任务条目（分组 + 标题）是否属于人工验收项
pub fn is_manual_acceptance_entry(group: &str, title: &str) -> bool {
    is_manual_acceptance_group(group) || is_manual_acceptance_title(title)
}

/// 方案挑刺指令末尾必须追加的结论上报要求（hub 构造挑刺指令时拼接）
pub fn openspec_critic_report_clause() -> &'static str {
    "\n\n审查完成后必须执行 `arbiter-ctl spec critic pass \"结论\"`（无阻塞缺陷）或 `arbiter-ctl spec critic block \"结论\"`（存在必须先修订方案的缺陷）上报挑刺结论；未上报视为挑刺未完成。"
}

/// `[Bug]` 修复任务派发指令追加的 escalate 纪律（`bug_id` 未知时用 `<id>` 占位）
pub fn openspec_bug_fix_escalate_clause(bug_id: Option<u32>) -> String {
    let id = bug_id.map_or_else(|| "<id>".to_string(), |n| n.to_string());
    format!(
        "\n\n## Bug 修复纪律\n严禁偏离现有方案（`design.md` / `specs/`）直接改代码；若修复必须偏离方案或发现方案本身有缺陷，立即停止改码并执行 `arbiter-ctl spec bug escalate {id} --reason \"原因\"` 升级为方案缺陷，待方案修订同步后再继续。"
    )
}

fn bug_change_context(
    spec_root: Option<&Path>,
    change: &str,
    business_repos: &[(String, PathBuf)],
    change_id: Option<&str>,
    md: &mut Vec<String>,
) {
    if let Some(sr) = resolve_effective_spec_root(spec_root) {
        md.push(format!(
            "- 总需求提案目录: `{}`",
            sr.join("openspec").join("changes").join(change).display()
        ));
    }
    for (repo_name, repo_path) in business_repos {
        let sub_dir = resolve_subrepo_change_dir(repo_path, change, change_id);
        md.push(format!(
            "- `{repo_name}`: 代码目录 `{}` · 变更目录 `{}`（Bug 详情 `bugs/BUG-N.md`）",
            repo_path.display(),
            sub_dir.display()
        ));
    }
}

/// 测试缺陷归因分流指令（交规划槽位）：对照 Bug、现有方案与代码给出归因类型与证据，并执行 `spec bug triage`
pub fn prepare_openspec_bug_triage_dispatch(
    spec_root: Option<&Path>,
    change: &str,
    bug_id: u32,
    bug_title: &str,
    business_repos: &[(String, PathBuf)],
    change_id: Option<&str>,
) -> Result<(PathBuf, String)> {
    prepare_openspec_bug_triage_dispatch_with_prompt_dir(
        spec_root,
        change,
        bug_id,
        bug_title,
        business_repos,
        change_id,
        None,
    )
}

/// 测试缺陷归因分流指令（交规划槽位，支持显式指定派发目录）：对照 Bug、现有方案与代码给出归因类型与证据，并执行 `spec bug triage`
pub fn prepare_openspec_bug_triage_dispatch_with_prompt_dir(
    spec_root: Option<&Path>,
    change: &str,
    bug_id: u32,
    bug_title: &str,
    business_repos: &[(String, PathBuf)],
    change_id: Option<&str>,
    prompt_dir: Option<&Path>,
) -> Result<(PathBuf, String)> {
    let prompt_dir =
        prompt_dir.map_or_else(|| resolve_dispatch_prompt_dir(spec_root), Path::to_path_buf);
    fs::create_dir_all(&prompt_dir)?;
    let prompt_path = prompt_dir.join(format!("bug-triage-{change}-bug{bug_id}.md"));
    let mut md = vec![
        format!("# 测试缺陷归因分流指令 · BUG-{bug_id} · {change}\n"),
        openspec_rule_priority_header().to_string(),
    ];
    md.push(format!("- Bug 标题: {bug_title}"));
    bug_change_context(spec_root, change, business_repos, change_id, &mut md);
    md.push(
        "\n## 归因要求（只读）\n\
         1. 阅读 `bugs/BUG-N.md`，对照现有 `design.md` / `specs/` / `test-plan.md` 与真实代码，判断归因类型：`impl`（实现缺陷，方案正确）、`design`（方案缺陷）、`requirement`（需求缺陷）、`invalid`（非缺陷）；\n\
         2. 必须给出可核对的证据（文件路径/行号/方案章节/需求条目）；\n\
         3. **严重级别判定标准（`P0`~`P3`）**：`P0` 阻塞主流程/崩溃/数据损坏；`P1` 核心主流程不可用；`P2` 一般功能或体验缺陷；`P3` 轻微文案或样式问题；非缺陷（`invalid`）可省略级别。级别仅作为建议随归因一并上报，不直接改写缺陷当前级别；\n\
         4. 严禁修改业务代码与任何 OpenSpec 文档；归因仅为待确认建议，最终类型、级别与状态流转由用户确认；\n\
         5. **非缺陷（`invalid`）只读红线**：若判定为 `invalid`（非缺陷），仅允许执行 `arbiter-ctl spec bug triage <id> --kind invalid --reason \"<依据>\"` 上报待确认建议，**严禁传 `--confirm` 参数，亦严禁调用 `arbiter-ctl spec bug close`**（最终确认关闭必须由用户在看板或命令行显式执行）。\n\n\
         ## 结论上报\n\
         执行 `arbiter-ctl spec bug triage <id> --kind impl|design|requirement|invalid [--severity P0|P1|P2|P3] --reason \"证据与原因\"`，其中 `--reason` 为必填项，`--severity` 为可选的定级建议（按上述判定标准给出，非缺陷可省略）（判定为 `invalid` 时同样仅执行此建议命令，严禁附加 `--confirm`，亦严禁调用 `arbiter-ctl spec bug close` 直接关闭缺陷）。"
            .to_string(),
    );
    md.push(openspec_chinese_doc_constraints_section().to_string());
    fs::write(&prompt_path, md.join("\n"))?;
    let short_msg = format!(
        "[Bug 归因 · BUG-{bug_id} · Change: {change}] {bug_title}\n\
         请阅读 `{}`，只读对照方案与代码给出归因类型、建议级别（P0 阻塞主流程/崩溃/数据损坏；P1 核心主流程不可用；P2 一般功能或体验缺陷；P3 轻微文案或样式问题）与证据，并执行 `arbiter-ctl spec bug triage {bug_id} --kind impl|design|requirement|invalid [--severity P0|P1|P2|P3] --reason \"证据与原因\"`（`--reason` 必填；若判定为 `invalid`，仅上报建议，严禁传 `--confirm` 亦严禁调用 `arbiter-ctl spec bug close`，最终关闭由用户显式确认）。",
        prompt_path.display()
    );
    Ok((prompt_path, short_msg))
}

/// 方案缺陷批量增量修订指令（同一轮多个 `(bug_id, 标题)` 合并为一次修订，交规划槽位）
pub fn prepare_openspec_bug_design_revision_dispatch(
    spec_root: Option<&Path>,
    change: &str,
    bugs: &[(u32, String)],
    business_repos: &[(String, PathBuf)],
    change_id: Option<&str>,
) -> Result<(PathBuf, String)> {
    prepare_openspec_bug_design_revision_dispatch_with_prompt_dir(
        spec_root,
        change,
        bugs,
        business_repos,
        change_id,
        None,
    )
}

/// 方案缺陷批量增量修订指令（同一轮多个 `(bug_id, 标题)` 合并为一次修订，交规划槽位，支持显式指定派发目录）
pub fn prepare_openspec_bug_design_revision_dispatch_with_prompt_dir(
    spec_root: Option<&Path>,
    change: &str,
    bugs: &[(u32, String)],
    business_repos: &[(String, PathBuf)],
    change_id: Option<&str>,
    prompt_dir: Option<&Path>,
) -> Result<(PathBuf, String)> {
    let prompt_dir =
        prompt_dir.map_or_else(|| resolve_dispatch_prompt_dir(spec_root), Path::to_path_buf);
    fs::create_dir_all(&prompt_dir)?;
    let prompt_path = prompt_dir.join(format!("bug-design-revision-{change}.md"));
    let mut md = vec![
        format!("# 方案缺陷批量增量修订指令 · {change}\n"),
        openspec_rule_priority_header().to_string(),
    ];
    bug_change_context(spec_root, change, business_repos, change_id, &mut md);
    md.push("\n## 本轮待修订的方案缺陷".to_string());
    for (id, title) in bugs {
        md.push(format!("- BUG-{id}：{title}（详情 `bugs/BUG-{id}.md`）"));
    }
    let overall_clause = if business_repos.len() >= 2 {
        let external_spec_hub = spec_root
            .is_some_and(|sr| is_external_spec_root(sr, business_repos));
        if external_spec_hub {
            "（有效需改造业务仓 `>= 2` 时含外部 SpecHub 变更目录跨仓共享 `overall-design.md`；扣除 `--kind redundant` 后仅剩 1 个有效仓严禁生成 `overall-design.md`）"
        } else {
            "（有效需改造业务仓 `>= 2` 时含主业务仓变更目录跨仓共享 `overall-design.md`（无外部 SpecHub 时回退主业务仓兜底）；扣除 `--kind redundant` 后仅剩 1 个有效仓严禁生成 `overall-design.md`）"
        }
    } else {
        "（单仓模式严禁生成 `overall-design.md`；若检出遗留旧 `overall-design.md`，将有价值内容并入 `design.md` 后删除旧文件）"
    };
    md.push(format!(
        "\n## 增量修订要求（必须严格遵守）\n\
         1. **合并为一次增量修订**：上述 Bug 一并分析、一次修订，不得逐个重写整份方案；\n\
         2. **原地修订受影响章节与 Mermaid 图表**：只改受影响的 `design.md`{overall_clause} 章节及对应 Mermaid 图、`specs/`、`tasks.md`、`test-plan.md`（仅面向验收/手工/接口自测场景），禁止整文件重写，禁止新增补丁式章节；\n\
         3. **冗余仓收口**：`--kind redundant` 仓严禁生成规划文档，保留仓文档严禁提及该冗余仓改造或“需卸载/移除 Worktree”（若涉及跨仓只读接口/上下游契约依赖，仅说明契约依赖，同样严禁提及卸载/移除 Worktree）；\n\
         4. **严禁覆盖 `tasks.md` 已有 `[x]`、已有任务键及 `Doing`/`Review` 在途任务**：写前必须串联执行 `arbiter-ctl spec status` 与 `arbiter-ctl spec bug list` 并二次读取磁盘最新 `tasks.md`，新增任务优先通过 `--group` 归入所属稳态模块分组（省略 `--group` 时可继承关联任务模块分组）；缺陷方案修订阶段不得自行合并任务（合法人工验收合并仅限增量重算与按需整编，且必须按写前联查逐仓逐键核对 `arbiter-ctl spec status` 运行态为 `Todo`、磁盘未勾选（`[ ]`）、`arbiter-ctl spec bug list`/`depends_on` 联查无外部任务依赖或缺陷引用的分散 `[人工验收]` 任务，任一运行态非 `Todo`、磁盘缺失/已勾选/条目缺失或联查缺失/冲突一律保留（fail-closed），不得仅凭磁盘 `[ ]` 判断（`Doing`/`Review` 也可是 `[ ]`）），其余既有非人工任务键/标题与 `[x]` 严格保护；\n\
         5. **生成修复任务**：每个 Bug 通过 `arbiter-ctl spec add \"修复任务\" --bug <id>` 生成关联修复任务（动词 + 对象 + 涉及文件 + 关联 `design.md` 章节 + 验证方式，禁止拆出单测任务或写入测试方法验证条件）；\n\
         6. **收尾**：依次执行 `arbiter-ctl spec validate` 与 `arbiter-ctl spec sync-design`，并汇报修订摘要。"
    ));
    md.push(OPENSPEC_DESIGN_CRITIC_SCOPE_GUARD.to_string());
    md.push(openspec_tasks_prewrite_guard_section().to_string());
    md.push(openspec_test_plan_skeleton_section().to_string());
    md.push(openspec_cohesive_doc_rules_section().to_string());
    md.push(openspec_chinese_doc_constraints_section().to_string());
    fs::write(&prompt_path, md.join("\n"))?;
    let ids = bugs
        .iter()
        .map(|(id, _)| format!("BUG-{id}"))
        .collect::<Vec<_>>()
        .join("、");
    let short_msg = format!(
        "[方案缺陷增量修订 · Change: {change} · {ids}]\n\
         请阅读 `{}`，合并增量修订受影响的 design/specs/tasks/test-plan（原地修订章节与 Mermaid 图），用 `arbiter-ctl spec add \"任务\" --bug <id>` 生成修复任务，最后依次执行 `arbiter-ctl spec validate` 与 `arbiter-ctl spec sync-design`。",
        prompt_path.display()
    );
    Ok((prompt_path, short_msg))
}

/// 渲染追加到 test-plan.md「## 3. Bug 回归用例（测试反馈）」的回归用例表行（以换行结尾）
pub fn render_bug_regression_case(
    bug_id: u32,
    title: &str,
    related_task: Option<&str>,
    fix_task_key: Option<&str>,
) -> String {
    let title = title.replace('|', "\\|").replace('\n', " ");
    let related = related_task.map_or(String::new(), |t| format!("，关联任务 #{t}"));
    let fix = fix_task_key.map_or(String::new(), |t| format!("（修复任务 #{t}）"));
    format!(
        "| TC-BUG-{bug_id} | BUG-{bug_id} 回归：{title}{related}{fix} | 按 `bugs/BUG-{bug_id}.md` 复现步骤重放，并回归关联功能主流程 | 原缺陷不再复现，关联主流程无回退 |\n"
    )
}

/// OpenSpec 文档指纹（change 目录 + 子仓变更目录），供 hub 与 UI 共用
pub fn openspec_docs_fingerprint(spec_root: &Path, change: &str, extra_dirs: &[PathBuf]) -> u64 {
    compute_change_dir_fingerprint_multi(spec_root, change, extra_dirs)
}

/// 根据用户输入（含中文需求描述）生成语义化的 OpenSpec Change slug
pub fn suggest_change_slug(input: &str) -> String {
    let first_line = input
        .lines()
        .map(str::trim)
        .map(|l| l.trim_start_matches(['#', '-', '*', '>', ' ']).trim())
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let sample: String = first_line.chars().take(160).collect();

    const ZH_GLOSSARY: &[(&str, &str)] = &[
        ("智能运营", "smart-ops"),
        ("工作空间", "workspace"),
        ("白名单", "allowlist"),
        ("黑名单", "blocklist"),
        ("机器人", "robot"),
        ("外呼", "outbound"),
        ("电销", "telemarketing"),
        ("催收", "collection"),
        ("质检", "qc"),
        ("坐席", "seat"),
        ("工单", "ticket"),
        ("案件", "case"),
        ("名单", "list"),
        ("客户", "customer"),
        ("回款", "repay"),
        ("还款", "repay"),
        ("减免", "reduction"),
        ("委外", "outsource"),
        ("诉讼", "litigation"),
        ("保险", "insurance"),
        ("营销", "marketing"),
        ("短信", "sms"),
        ("录音", "recording"),
        ("语音", "voice"),
        ("告警", "alarm"),
        ("队列", "queue"),
        ("分单", "dispatch"),
        ("策略", "strategy"),
        ("规则", "rule"),
        ("批次", "batch"),
        ("标签", "tag"),
        ("审批", "approval"),
        ("看板", "dashboard"),
        ("报表", "report"),
        ("统计", "stats"),
        ("预测", "predict"),
        ("并发", "concurrency"),
        ("幂等", "idempotent"),
        ("回调", "callback"),
        ("网关", "gateway"),
        ("权限", "auth"),
        ("菜单", "menu"),
        ("登录", "login"),
        ("存储", "storage"),
        ("工作区", "workspace"),
        ("终端", "terminal"),
        ("离线", "offline"),
        ("在线", "online"),
        ("文件", "file"),
        ("空行", "empty"),
        ("为空", "empty"),
        ("空白", "empty"),
        ("跳过", "skip"),
        ("忽略", "ignore"),
        ("过滤", "filter"),
        ("导出", "export"),
        ("导入", "import"),
        ("下载", "download"),
        ("上传", "upload"),
        ("同步", "sync"),
        ("重试", "retry"),
        ("超时", "timeout"),
        ("任务", "task"),
        ("字段", "field"),
        ("配置", "config"),
        ("模板", "template"),
        ("弹窗", "modal"),
        ("预览", "preview"),
        ("搜索", "search"),
        ("查询", "query"),
        ("分页", "pagination"),
        ("缓存", "cache"),
        ("加密", "encrypt"),
        ("校验", "validate"),
        ("审核", "review"),
        ("归档", "archive"),
        ("清理", "clean"),
        ("迁移", "migrate"),
        ("重构", "refactor"),
        ("优化", "optimize"),
        ("修复", "fix"),
        ("新增", "add"),
        ("增加", "add"),
        ("添加", "add"),
        ("支持", "support"),
        ("删除", "delete"),
        ("移除", "remove"),
        ("更新", "update"),
        ("升级", "upgrade"),
        ("修改", "update"),
        ("详情", "detail"),
        ("列表", "list"),
        ("记录", "record"),
        ("状态", "status"),
        ("日志", "log"),
        ("历史", "history"),
        ("消息", "msg"),
        ("通知", "notify"),
        ("接口", "api"),
        ("自动", "auto"),
        ("批量", "batch"),
        ("开关", "toggle"),
        ("限流", "ratelimit"),
        ("去重", "dedup"),
        ("排序", "sort"),
        ("拆分", "split"),
        ("合并", "merge"),
        ("展示", "display"),
        ("显示", "display"),
        ("隐藏", "hide"),
        ("切换", "switch"),
        ("创建", "create"),
        ("新建", "create"),
        ("生成", "generate"),
        ("粘贴", "paste"),
        ("拖拽", "drag"),
        ("图片", "image"),
        ("附件", "attachment"),
        ("空", "empty"),
    ];

    let mut tokens: Vec<String> = Vec::new();
    let mut idx = 0usize;
    while idx < sample.len() {
        let rest = &sample[idx..];
        let mut matched_zh = false;
        for (zh, en) in ZH_GLOSSARY {
            if rest.starts_with(zh) {
                for part in en.split('-') {
                    if !part.is_empty() && !tokens.iter().any(|t| t == part) {
                        tokens.push(part.to_string());
                    }
                }
                idx += zh.len();
                matched_zh = true;
                break;
            }
        }
        if matched_zh {
            continue;
        }
        let ch = rest.chars().next().unwrap();
        if ch.is_ascii_alphanumeric() {
            let mut end = idx + ch.len_utf8();
            while end < sample.len() {
                let nc = sample[end..].chars().next().unwrap();
                if nc.is_ascii_alphanumeric() {
                    end += nc.len_utf8();
                } else {
                    break;
                }
            }
            let word = sample[idx..end].to_ascii_lowercase();
            if word.len() >= 2
                && !matches!(word.as_str(), "http" | "https" | "www" | "com" | "cn")
                && !tokens.iter().any(|t| t == &word)
            {
                tokens.push(word);
            }
            idx = end;
        } else {
            idx += ch.len_utf8();
        }
    }

    if !tokens.is_empty() {
        let mut out = String::new();
        for tok in tokens.into_iter().take(6) {
            let sep_len = usize::from(!out.is_empty());
            if out.len() + sep_len + tok.len() > 48 {
                break;
            }
            if !out.is_empty() {
                out.push('-');
            }
            out.push_str(&tok);
        }
        let trimmed = out.trim_matches('-').to_string();
        if trimmed.len() >= 3 {
            return trimmed;
        }
    }

    let secs = system_time_now_secs();
    let (mm, dd, hh, min) = unix_to_mmdd_hhmm(secs);
    format!("change-{mm:02}{dd:02}-{hh:02}{min:02}")
}

fn system_time_now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn unix_to_mmdd_hhmm(secs: i64) -> (u32, u32, u32, u32) {
    let local = secs + 8 * 3600;
    let days = local.div_euclid(86_400);
    let rem = local.rem_euclid(86_400);
    let hh = (rem / 3600) as u32;
    let min = ((rem % 3600) / 60) as u32;
    // Howard Hinnant civil-from-days algorithm
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let dd = doy - (153 * mp + 2) / 5 + 1;
    let mm = if mp < 10 { mp + 3 } else { mp - 9 };
    (mm, dd, hh, min)
}

/// 新建 OpenSpec Change（支持 skip_specs 轻量模式）
pub fn create_openspec_change_ex(spec_root: &Path, slug: &str, skip_specs: bool) -> Result<String> {
    let created = create_openspec_change(spec_root, slug)?;
    if skip_specs {
        let change_dir = spec_root.join("openspec").join("changes").join(&created);
        fs::create_dir_all(&change_dir)?;
        let meta_path = change_dir.join(".openspec.yaml");
        fs::write(&meta_path, "schema: spec-driven\nskip_specs: true\n")?;
    }
    Ok(created)
}

/// 新建 OpenSpec Change
pub fn create_openspec_change(spec_root: &Path, slug: &str) -> Result<String> {
    let clean = slug.trim();
    if clean.is_empty()
        || !clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!("Change 标识仅允许字母、数字、'-' 与 '_'");
    }
    if resolve_executable_in_env("openspec").is_some()
        && let Ok(out) = run_openspec_cmd(spec_root, &["new", "change", clean, "--no-color"])
    {
        if out.status.success() {
            return Ok(clean.to_string());
        }
    }
    let dir = spec_root.join("openspec").join("changes").join(clean);
    fs::create_dir_all(&dir)?;
    Ok(clean.to_string())
}

const DEFAULT_OPENSPEC_CONFIG_YAML: &str = "\
schema: spec-driven

context: |
  所有 artifact（除 OpenSpec 强制英文结构锚点外）请使用中文撰写，并优先查阅目标仓库已有源码与 `docs/architecture.md`。

rules:
  proposal:
    - 首行直接输出 `# 需求标题`，禁止注入私有版本注释头。
    - 坚持需求描述与技术实现分离，按标准骨架包含 `## Why`、`## What Changes`、`## Capabilities`、`## 验收标准` 表格与 `## Impact`。
    - 全程保持终态整体融合，按业务域组织单一连贯终态提案，禁止在标题、正文或验收标准残留 `[v4]`、`v5 新增` 等补丁标签。
    - 首稿可在文末记录首次定稿。增量修订必须在文末保留唯一的 `## 变更记录` 表格并追加本轮记录，缺表时新建。
    - 条件化 Mermaid 图表：存在多步分支/流转时附 `flowchart TD`；存在状态枚举流转时附 `stateDiagram-v2` + 状态说明表；纯配置/纯字段类显式注明「不涉及流程/状态流转」。
  design:
    - 先读取仓库 `docs/architecture.md`（若存在）并声明一致性或冲突点。
    - 采用固定 6 章骨架：1. 背景与约束 / 2. 目标与非目标 / 3. 核心流程与架构图 / 4. 关键设计决策 / 5. 边界条件与风险降级 / 6. 待确认问题（无则省略）。
    - 第 3 章必含 `flowchart TD` 与 `sequenceDiagram`（覆盖正常/异常/异步链路），涉及状态变更时必附 `stateDiagram-v2`；涉及表结构变更时第 4 章附完整 DDL 与 `erDiagram`。
    - 多轮增量与缺陷修订必须终态整体融合，对受影响章节与对应 Mermaid 图表执行原地修订并融入所属系统子域，严禁仅在文档末尾追加补丁段落或堆叠带 `（#N）`/`（BUG-N）` 编号的碎片段落。
  tasks:
    - 每条任务包含「动词 + 对象 + 涉及文件路径/模块 + 关联 `design.md` 章节 + 完成验证方式（编译命令/静态校验/可观察行为）」，禁止拆出单元测试任务或写入测试方法验证条件。
    - 非 `[人工验收]` 开发/修复任务的「验证：」句段仅允许列出可机器执行检查命令（如 `cargo check`、`cargo test`、`--self-check`、CLI 校验等），严禁将人工验收步骤、桌面 UI 交互或人工截图检查混入开发/修复任务前提条件。
    - 数据库 DDL 与跨仓接口契约独立作为第一组阻塞后续依赖实现组。
    - 按稳态功能模块维护分组并优先插回已有模块组尾（不再强制仅在文末追加新分组，禁止新建轮次/补丁/缺陷修复临时分组），严守不改已有非人工任务键值/标题、不抹除 `[x]`、不移动或改写 `Doing`/`Review` 在途任务所属分组与标题；仅允许在增量重算与按需整编中，按写前联查逐仓逐键核对 `arbiter-ctl spec status` 运行态为 `Todo`、磁盘未勾选（`[ ]`）且 `arbiter-ctl spec bug list`/`depends_on` 联查无外部任务依赖或缺陷引用的分散 `[人工验收]` 任务，才可合法合并收敛至文末 `## 人工验收`；任一运行态非 `Todo`、磁盘缺失/已勾选/条目缺失或联查缺失/冲突一律保留（fail-closed），不得仅凭磁盘 `[ ]` 判断（`Doing`/`Review` 也可是 `[ ]`）。
    - 所有 `[人工验收]` 任务统一收口至文末独立稳态分组 `## 人工验收`，按核心业务域收敛（单模块 1 条、多模块大变更 3~5 条），原地更新对应未开始条目，严禁散落开发分组、按轮次追加或新建轮次分组。
  specs:
    - 保留 `## Purpose`、`## ADDED|MODIFIED|REMOVED|RENAMED Requirements`、`### Requirement:`、`#### Scenario:`、`WHEN`、`THEN` 英文锚点，Requirement 与 Scenario 标题使用中文。
    - 按能力域合并同类新增或修订条款并按 `## RENAMED Requirements` 处理重命名，终态整体融合，严禁按修订轮次堆叠碎片条款。
  test-plan:
    - 仅面向端到端用户可感知闭环与高风险边界，禁止写入新增或执行单元测试要求。
    - 采用三层精简端到端骨架：`## 一、必测核心主路径（Smoke）`（1~3 条）、`## 二、按域精简专项回归`（按功能域聚合 8~15 条端到端用例，多轮增量原地覆盖淘汰旧步骤），严禁堆砌源码行号、内部函数/字段名或内部符号。
    - 文末仅保留唯一无编号 `## Bug 回归用例（测试反馈）` 四列表格（`| 用例编号 | 场景 | 复现与操作步骤 | 预期结果 |`），按 `TC-BUG-N` 幂等原地替换去重，不生成失效旧→新编号对照表。
";

fn should_populate_default_openspec_config(cfg_path: &Path) -> bool {
    let Ok(existing) = fs::read_to_string(cfg_path) else {
        return true;
    };
    let uncommented: Vec<&str> = existing
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    if uncommented
        .iter()
        .any(|l| l.starts_with("rules:") || l.starts_with("context:"))
    {
        return false;
    }
    uncommented.len() <= 1
}

/// 在目标目录初始化 OpenSpec
pub fn init_openspec_repo(target_dir: &Path) -> Result<String> {
    let os_dir = target_dir.join("openspec");
    let cfg_path = os_dir.join("config.yaml");
    if resolve_executable_in_env("openspec").is_some() {
        let out = run_openspec_cmd(target_dir, &["init", "--tools", "none", "--no-color"])?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if out.status.success() {
            if should_populate_default_openspec_config(&cfg_path) {
                fs::create_dir_all(&os_dir)?;
                fs::write(&cfg_path, DEFAULT_OPENSPEC_CONFIG_YAML)?;
            }
            return Ok(if text.is_empty() {
                "OpenSpec 初始化成功".to_string()
            } else {
                text
            });
        }
    }
    fs::create_dir_all(os_dir.join("changes"))?;
    fs::create_dir_all(os_dir.join("specs"))?;
    if should_populate_default_openspec_config(&cfg_path) {
        fs::write(&cfg_path, DEFAULT_OPENSPEC_CONFIG_YAML)?;
    }
    Ok(format!("已初始化 OpenSpec 目录: {}", os_dir.display()))
}

/// 校验 OpenSpec Change 规范合规性
pub fn validate_openspec_change(spec_root: &Path, change: &str) -> Result<(bool, String)> {
    let out = run_openspec_cmd(spec_root, &["validate", change, "--no-color"])?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let combined = match (stdout.is_empty(), stderr.is_empty()) {
        (true, true) => {
            if out.status.success() {
                format!("{change} 校验通过")
            } else {
                format!("{change} 校验未通过")
            }
        }
        (false, true) => stdout,
        (true, false) => stderr,
        (false, false) => format!("{stdout}\n{stderr}"),
    };
    Ok((out.status.success(), combined))
}

#[derive(Debug, Clone)]
pub struct RepoArchiveTarget {
    pub repo_name: String,
    pub repo_path: PathBuf,
    /// 通过 find_subrepo_change_dir(repo_path, slug, change_id) 解析出的真实目录名
    pub change_dir_name: String,
    pub is_spec_hub: bool,
    pub skip_specs: bool,
}

/// 归档基准分支探测结果（区分 Git 有效基准、非 Git 本地目录与无效目标）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveBaseProbeResult {
    Valid { base_ref: String, ahead_count: usize },
    NonGitLocal,
    InvalidTarget { target: String, reason: String },
}

/// 单仓带分支归档、知识沉淀与自动 MR 的执行输入
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoArchiveBranchInput {
    pub repo_name: String,
    pub repo_path: PathBuf,
    /// 本仓实际变更目录名；若为 None 则仅基于本仓实现与主仓提案做知识沉淀
    pub change_dir_name: Option<String>,
    pub change_slug: String,
    /// 总仓 `proposal.md` 路径（子仓无本地 proposal.md 时提供需求背景）
    pub hub_proposal_path: Option<PathBuf>,
    pub is_spec_hub: bool,
    pub skip_specs: bool,
    #[serde(default)]
    pub target_base_branch: Option<String>,
    #[serde(default)]
    pub target_base_origin: Option<BaseRefOrigin>,
}

#[derive(Debug, Clone)]
pub struct RepoArchiveResult {
    pub repo_name: String,
    pub change_dir_name: String,
    pub is_spec_hub: bool,
    pub ok: bool,
    pub message: String,
    pub source_branch: Option<String>,
    pub archive_branch: Option<String>,
    pub knowledge_path: Option<String>,
    pub mr_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WorkspaceArchiveReport {
    pub all_ok: bool,
    /// 按「全部业务子仓 -> 总仓 SpecHub」顺序执行的结果列表
    pub results: Vec<RepoArchiveResult>,
}

#[derive(Debug, Clone)]
pub struct RepoValidateTarget {
    pub repo_name: String,
    pub repo_path: PathBuf,
    pub change_dir_name: String,
    pub is_spec_hub: bool,
}

#[derive(Debug, Clone)]
pub struct WorkspaceValidateReport {
    pub all_ok: bool,
    /// 按仓汇总的校验结果：(repo_name, ok, raw_report)
    pub repo_reports: Vec<(String, bool, String)>,
    pub merged_report: String,
}

/// 当总仓（SpecHub）变更目录无 `specs/` 时，调用 `--json` 解析 `items[].issues` 精准豁免 `CHANGE_NO_DELTAS`
fn validate_spec_hub_without_specs(spec_root: &Path, change: &str) -> Result<(bool, String)> {
    let out = run_openspec_cmd(spec_root, &["validate", change, "--json", "--no-color"])?;
    let stdout_raw = String::from_utf8_lossy(&out.stdout);
    let stdout = stdout_raw.trim();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();

    if let Ok(val) = serde_json::from_str::<Value>(stdout)
        && let Some(items) = val.get("items").and_then(|v| v.as_array())
    {
        let mut all_issues: Vec<(&str, &str, &str)> = Vec::new();
        for item in items {
            if let Some(issues) = item.get("issues").and_then(|v| v.as_array()) {
                for issue in issues {
                    let level = issue.get("level").and_then(|v| v.as_str()).unwrap_or("");
                    let path = issue.get("path").and_then(|v| v.as_str()).unwrap_or("");
                    let message = issue.get("message").and_then(|v| v.as_str()).unwrap_or("");
                    all_issues.push((level, path, message));
                }
            }
        }
        let error_issues: Vec<&(&str, &str, &str)> = all_issues
            .iter()
            .filter(|(level, _, _)| level.eq_ignore_ascii_case("ERROR"))
            .collect();
        if error_issues.is_empty() && out.status.success() {
            return Ok((true, format!("{change} 校验通过")));
        }
        if !error_issues.is_empty()
            && error_issues
                .iter()
                .all(|(_, _, msg)| msg.contains("Change must have at least one delta"))
        {
            return Ok((
                true,
                format!(
                    "{change} 校验通过（总分仓模式已自动豁免总仓无 `specs/`，无需在 `.openspec.yaml` 写入 `skip_specs: true`）"
                ),
            ));
        }
        if !all_issues.is_empty() {
            let formatted = all_issues
                .iter()
                .map(|(level, path, msg)| {
                    if path.is_empty() {
                        format!("[{level}] {msg}")
                    } else {
                        format!("[{level}] {path}: {msg}")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            return Ok((false, formatted));
        }
        if !out.status.success() {
            return Ok((false, format!("{change} 校验未通过")));
        }
    }

    let combined = match (stdout.is_empty(), stderr.is_empty()) {
        (true, true) => {
            if out.status.success() {
                format!("{change} 校验通过")
            } else {
                format!("{change} 校验未通过")
            }
        }
        (false, true) => stdout.to_string(),
        (true, false) => stderr,
        (false, false) => format!("{stdout}\n{stderr}"),
    };
    Ok((out.status.success(), combined))
}

struct MarkdownFenceTracker {
    active: Option<(char, usize)>,
}

impl MarkdownFenceTracker {
    fn new() -> Self {
        Self { active: None }
    }

    fn step(&mut self, trimmed: &str) -> bool {
        if let Some((fc, flen)) = self.active {
            let count = trimmed.chars().take_while(|&c| c == fc).count();
            if count >= flen && trimmed[count..].trim().is_empty() {
                self.active = None;
            }
            return true;
        }
        if let Some(fc @ ('`' | '~')) = trimmed.chars().next() {
            let count = trimmed.chars().take_while(|&c| c == fc).count();
            if count >= 3 && !(fc == '`' && trimmed[count..].contains('`')) {
                self.active = Some((fc, count));
                return true;
            }
        }
        false
    }
}

fn parse_markdown_heading(trimmed: &str) -> Option<(usize, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = trimmed[hashes..].strip_prefix(' ')?;
    Some((hashes, rest.trim()))
}

fn has_prefix_digits(s: &str, prefix: &str) -> bool {
    let mut rest = s;
    while let Some(pos) = rest.find(prefix) {
        let after = &rest[pos + prefix.len()..];
        if after.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            return true;
        }
        rest = after;
    }
    false
}

fn has_bracketed_v_digits(s: &str) -> bool {
    let mut rest = s;
    while let Some(pos) = rest.find("[v") {
        let after = &rest[pos + 2..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && after.as_bytes().get(digits) == Some(&b']') {
            return true;
        }
        rest = after;
    }
    false
}

fn has_v_digits_with_suffix(s: &str, suffixes: &[&str]) -> bool {
    for (idx, ch) in s.char_indices() {
        if ch != 'v' {
            continue;
        }
        if idx > 0
            && s[..idx]
                .chars()
                .next_back()
                .is_some_and(|p| p.is_ascii_alphanumeric())
        {
            continue;
        }
        let after_v = &s[idx + 1..];
        let dlen = after_v.bytes().take_while(u8::is_ascii_digit).count();
        if dlen == 0 {
            continue;
        }
        let after_digits = after_v[dlen..].trim_start_matches([' ', '\t', '-', '_']);
        if suffixes.iter().any(|suf| after_digits.starts_with(suf)) {
            return true;
        }
    }
    false
}

fn is_fragmented_task_group_heading(heading: &str) -> bool {
    let lower = heading.to_ascii_lowercase();
    has_v_digits_with_suffix(&lower, &["增量", "补丁", "修订", "追加"])
        || has_bracketed_v_digits(&lower)
        || has_prefix_digits(&lower, "（v")
        || has_prefix_digits(&lower, "(v")
        || (lower.contains("缺陷修复") && has_prefix_digits(&lower, "bug-"))
        || [
            "bug 修复（测试反馈）",
            "bug 修复(测试反馈)",
            "bug修复（测试反馈）",
            "bug修复(测试反馈)",
            "增量补充",
            "后续补充",
            "追加任务",
            "补丁分组",
        ]
        .iter()
        .any(|kw| lower.contains(kw))
        || has_prefix_digits(&lower, "（#")
        || has_prefix_digits(&lower, "(#")
        || has_prefix_digits(&lower, "（bug-")
        || has_prefix_digits(&lower, "(bug-")
}

fn is_fragmented_design_heading(heading: &str) -> bool {
    let lower = heading.to_ascii_lowercase();
    has_prefix_digits(&lower, "（#")
        || has_prefix_digits(&lower, "(#")
        || has_prefix_digits(&lower, "（bug-")
        || has_prefix_digits(&lower, "(bug-")
        || has_v_digits_with_suffix(&lower, &["增量", "补丁", "修订"])
        || has_bracketed_v_digits(&lower)
        || ["补丁小节", "增量补丁", "追加补丁"]
            .iter()
            .any(|kw| lower.contains(kw))
}

/// 检测显式括号版本标签：`[v2]`、`【v2】`、`(v2)`、`（v2）`（括号内 trim 后须为 `v` + 全数字，大小写不敏感）
fn has_bracketed_version_label(s: &str) -> bool {
    const PAIRS: [(char, char); 4] = [('[', ']'), ('【', '】'), ('(', ')'), ('（', '）')];
    for (open, close) in PAIRS {
        let mut rest = s;
        while let Some(pos) = rest.find(open) {
            let after = &rest[pos + open.len_utf8()..];
            let Some(end) = after.find(close) else {
                break;
            };
            let inner = after[..end].trim();
            if let Some(digits) = inner
                .strip_prefix('v')
                .or_else(|| inner.strip_prefix('V'))
                && !digits.is_empty()
                && digits.bytes().all(|b| b.is_ascii_digit())
            {
                return true;
            }
            rest = &after[end + close.len_utf8()..];
        }
    }
    false
}

/// 检测显式 `轮次` 标签形态：`轮次` 后（跳过空白与分隔符）紧跟 ASCII 数字、中文数字或闭合括号才命中；
/// `轮次上限` / `轮次统计` / `轮次配置` 等业务描述不命中。
fn has_explicit_round_label(s: &str) -> bool {
    let mut rest = s;
    while let Some(pos) = rest.find("轮次") {
        let after = &rest[pos + "轮次".len()..];
        let after = after.trim_start_matches(|ch: char| {
            ch.is_whitespace() || matches!(ch, '-' | '_' | ':' | '：' | '/' | '·')
        });
        if let Some(ch) = after.chars().next()
            && (ch.is_ascii_digit()
                || is_zh_numeral_char(ch)
                || matches!(ch, ')' | '）' | ']' | '】' | '}' | '》'))
        {
            return true;
        }
        rest = after;
    }
    false
}

fn has_manual_round_label(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if has_v_digits_with_suffix(&lower, &["增量", "补丁", "修订", "追加"])
        || has_bracketed_version_label(&lower)
        || has_explicit_round_label(&lower)
    {
        return true;
    }
    // `第N轮` / `第N 轮` / `第二轮` 等轮次标签（扫描全部候选，避免前置非轮次 `第...` 遮蔽）
    let mut search = lower.as_str();
    while let Some(pos) = search.find('第') {
        let after = &search[pos + '第'.len_utf8()..];
        let mut end = 0usize;
        for (i, ch) in after.char_indices() {
            if ch.is_ascii_digit() || is_zh_numeral_char(ch) || ch.is_whitespace() {
                end = i + ch.len_utf8();
            } else {
                break;
            }
        }
        if end > 0 && after[end..].starts_with('轮') {
            return true;
        }
        search = after;
    }
    false
}

fn extract_tc_bug_id(cell: &str) -> Option<String> {
    let clean = cell.trim().trim_matches(|c| c == '`' || c == '*').trim();
    let lower = clean.to_ascii_lowercase();
    let digits = lower.strip_prefix("tc-bug-")?;
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        Some(format!("TC-BUG-{digits}"))
    } else {
        None
    }
}

fn heading_has_dead_numbering_prefix(heading: &str) -> bool {
    let trimmed = heading.trim_start();
    if strip_leading_numbering_prefix(trimmed) != trimmed {
        return true;
    }
    for (open, close) in [('(', ')'), ('（', '）')] {
        if let Some(after_open) = trimmed.strip_prefix(open)
            && let Some(close_idx) = after_open.find(close)
        {
            let inner = after_open[..close_idx].trim();
            if !inner.is_empty()
                && (inner.bytes().all(|b| b.is_ascii_digit())
                    || inner.chars().all(is_zh_numeral_char))
            {
                return true;
            }
        }
    }
    false
}

/// 只读检查当前变更目录下规划文档的连贯性软告警（绝不写入磁盘、不阻塞校验通过状态）
pub fn check_openspec_doc_cohesion_warnings(change_dir: &Path) -> Vec<String> {
    let mut warnings = Vec::new();

    if let Ok(raw) = fs::read_to_string(change_dir.join("tasks.md")) {
        let mut fence = MarkdownFenceTracker::new();
        for (idx, line) in raw.lines().enumerate() {
            let trimmed = line.trim();
            if fence.step(trimmed) {
                continue;
            }
            if let Some((level, heading)) = parse_markdown_heading(trimmed)
                && matches!(level, 2 | 3)
                && is_fragmented_task_group_heading(heading)
            {
                warnings.push(format!(
                    "[WARNING][cohesion] tasks.md 第 {} 行分组标题 `{heading}` 存在轮次/版本/补丁碎片命名，建议归并至稳态功能模块分组",
                    idx + 1
                ));
            }
        }
    }

    for doc_name in ["design.md", "overall-design.md"] {
        if let Ok(raw) = fs::read_to_string(change_dir.join(doc_name)) {
            let mut fence = MarkdownFenceTracker::new();
            for (idx, line) in raw.lines().enumerate() {
                let trimmed = line.trim();
                if fence.step(trimmed) {
                    continue;
                }
                if let Some((level, heading)) = parse_markdown_heading(trimmed)
                    && matches!(level, 2..=4)
                    && is_fragmented_design_heading(heading)
                {
                    warnings.push(format!(
                        "[WARNING][cohesion] {doc_name} 第 {} 行小节标题 `{heading}` 存在补丁编号或堆叠标识，建议原地融入所属系统子域章节及主图表",
                        idx + 1
                    ));
                }
            }
        }
    }

    if let Ok(raw) = fs::read_to_string(change_dir.join("test-plan.md")) {
        let mut fence = MarkdownFenceTracker::new();
        let mut tc_bug_lines: std::collections::BTreeMap<String, Vec<usize>> =
            std::collections::BTreeMap::new();
        let mut bug_heading_lines: Vec<usize> = Vec::new();

        for (idx, line) in raw.lines().enumerate() {
            let trimmed = line.trim();
            if fence.step(trimmed) {
                continue;
            }
            if let Some(after_pipe) = trimmed.strip_prefix('|')
                && let Some(first_cell) = after_pipe.split('|').next()
                && let Some(tc_id) = extract_tc_bug_id(first_cell)
            {
                tc_bug_lines.entry(tc_id).or_default().push(idx + 1);
            }
            if let Some((_, heading)) = parse_markdown_heading(trimmed) {
                let lower = heading.to_ascii_lowercase();
                if lower.contains("bug 回归用例") || lower.contains("bug回归用例") {
                    bug_heading_lines.push(idx + 1);
                    if heading_has_dead_numbering_prefix(heading) {
                        warnings.push(format!(
                            "[WARNING][cohesion] test-plan.md 第 {} 行章节 `{heading}` 带有数字或中文死编号前缀，建议改为无编号 `## Bug 回归用例（测试反馈）`",
                            idx + 1
                        ));
                    }
                }
            }
        }

        for (tc_id, lines) in tc_bug_lines {
            if lines.len() >= 2 {
                let lines_str = lines
                    .iter()
                    .map(usize::to_string)
                    .collect::<Vec<_>>()
                    .join("、");
                warnings.push(format!(
                    "[WARNING][cohesion] test-plan.md 表格首列存在重复回归用例 `{tc_id}`（出现 {} 次，行号: {lines_str}），请按 TC-BUG-N 原地替换去重",
                    lines.len()
                ));
            }
        }
        if bug_heading_lines.len() >= 2 {
            let lines_str = bug_heading_lines
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join("、");
            warnings.push(format!(
                "[WARNING][cohesion] test-plan.md 存在 {} 个 `Bug 回归用例` 章节标题（行号: {lines_str}），文末仅允许保留唯一 `## Bug 回归用例（测试反馈）`",
                bug_heading_lines.len()
            ));
        }
    }

    // 第 5 类：未完成人工验收任务碎片化/轮次命名/超稳态收敛上限（只读扫描，已勾选 `[x]` 历史项完全豁免）
    if let Ok(raw) = fs::read_to_string(change_dir.join("tasks.md")) {
        let tasks = parse_tasks_markdown_str(&raw);
        let mut non_manual_groups: std::collections::BTreeSet<String> =
            std::collections::BTreeSet::new();
        for t in &tasks {
            if !is_manual_acceptance_group(&t.group) {
                non_manual_groups.insert(t.group.clone());
            }
        }
        let module_count = non_manual_groups.len();
        let max_manual_entries = if module_count <= 1 { 1 } else { 5 };
        let mut unfinished_in_exclusive_manual_groups = 0usize;
        for t in &tasks {
            if t.done {
                continue;
            }
            let group_is_manual = is_manual_acceptance_group(&t.group);
            let is_manual = is_manual_acceptance_entry(&t.group, &t.text);
            if is_manual && !group_is_manual {
                warnings.push(format!(
                    "[WARNING][cohesion] tasks.md 第 {} 行未完成人工验收任务 `{}`（分组 `{}`）分散滞留在非 `## 人工验收` 分组，建议归并收敛至文末 `## 人工验收` 分组",
                    t.line_idx + 1,
                    t.task_key,
                    t.group
                ));
            }
            if is_manual && (has_manual_round_label(&t.group) || has_manual_round_label(&t.text))
            {
                warnings.push(format!(
                    "[WARNING][cohesion] tasks.md 第 {} 行未完成人工验收任务 `{}`（分组 `{}`）的标题或分组含轮次/补丁标签，建议原地更新至文末稳态 `## 人工验收` 分组并去除轮次命名",
                    t.line_idx + 1,
                    t.task_key,
                    t.group
                ));
            }
            if group_is_manual {
                unfinished_in_exclusive_manual_groups += 1;
            }
        }
        if unfinished_in_exclusive_manual_groups > max_manual_entries {
            warnings.push(format!(
                "[WARNING][cohesion] tasks.md 文末专属人工验收分组内未完成条目共 {} 条，超出稳态收敛上限 {} 条（有效非人工模块分组 {} 个，{}），建议按核心业务域收敛为{}",
                unfinished_in_exclusive_manual_groups,
                max_manual_entries,
                module_count,
                if module_count <= 1 {
                    "单模块上限 1 条"
                } else {
                    "多模块目标 3~5 条、上限 5 条"
                },
                if module_count <= 1 {
                    "单模块 1 条"
                } else {
                    "多模块 3~5 条"
                }
            ));
        }
    }

    warnings
}

/// 按需整编现有 OpenSpec 变更文档的派发选项
#[derive(Debug, Clone, Default)]
pub struct ConsolidateDocsOptions {
    pub include_proposal: bool,
    pub has_in_flight_tasks: bool,
    pub in_flight_task_keys: Vec<String>,
    pub external_spec_hub_readonly: bool,
    pub effective_business_repos: Vec<(String, PathBuf)>,
    pub change_id: Option<String>,
    /// 存在活跃 `depends_on` 或缺陷 `related_task`/`fix_task_key` 引用的受保护任务键
    pub protected_referenced_task_keys: Vec<String>,
}

static CONSOLIDATE_PROMPT_SEQ: AtomicU64 = AtomicU64::new(1);

/// 生成按需整编 OpenSpec 多轮修订文档的派发指令与提示文件
pub fn prepare_openspec_consolidate_dispatch(
    spec_root: &Path,
    change: &str,
    prompt_dir: &Path,
    opts: &ConsolidateDocsOptions,
) -> Result<(PathBuf, String)> {
    fs::create_dir_all(prompt_dir)?;
    let ts_ms = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let pid = std::process::id();
    let prompt_path = loop {
        let seq = CONSOLIDATE_PROMPT_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = prompt_dir.join(format!("consolidate-{change}-{ts_ms}-{pid}-{seq}.md"));
        if !candidate.exists() {
            break candidate;
        }
    };
    let hub_change_dir = spec_root.join("openspec").join("changes").join(change);
    let is_multi_repo = opts.effective_business_repos.len() >= 2;

    let mut md = vec![
        format!("# OpenSpec 按需文档终态整编指令 · {change}\n"),
        openspec_rule_priority_header().to_string(),
    ];
    md.push(format!("- 规范根目录: `{}`", spec_root.display()));
    md.push(format!("- 总仓变更目录: `{}`", hub_change_dir.display()));
    if let Some(cid) = opts.change_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        md.push(format!("- 需求单号: `{cid}`"));
    }

    md.push("\n## 整编目标文档范围".to_string());
    if opts.external_spec_hub_readonly {
        md.push(format!(
            "- **需求总仓 `proposal.md`（只读锁定）**: `{}` —— 外部只读规范总仓下 `proposal.md` 始终只读锁定（即使 `include_proposal = true` 亦不可改写或覆盖），仅允许整编多有效业务仓共享 `overall-design.md` 及其余业务仓文档。",
            hub_change_dir.join("proposal.md").display()
        ));
    } else if !opts.include_proposal {
        md.push(format!(
            "- **需求提案 `proposal.md`（默认保留）**: `{}` —— 本次未开启 `include_proposal`，默认不动 `proposal.md`。",
            hub_change_dir.join("proposal.md").display()
        ));
    } else {
        md.push(format!(
            "- **需求提案 `proposal.md`（允许整编）**: `{}` —— 按终态融合整编，归并业务域规则与唯一 `## 验收标准` 表，去除补丁标签，并在文末保留唯一 `## 变更记录` 表。",
            hub_change_dir.join("proposal.md").display()
        ));
    }

    if opts.effective_business_repos.is_empty() {
        md.push(format!(
            "- **单仓变更目录**: `{}`（`design.md`、`specs/`、`tasks.md`、`test-plan.md`；单仓模式严禁生成 `overall-design.md`）",
            hub_change_dir.display()
        ));
    } else {
        if is_multi_repo {
            let external_spec_hub_here =
                is_external_spec_root(spec_root, &opts.effective_business_repos);
            let overall_target = multi_repo_overall_design_target(
                spec_root,
                &opts.effective_business_repos,
                None,
                change,
                opts.change_id.as_deref(),
            );
            let overall_target_note = if external_spec_hub_here {
                "统一落盘至外部 SpecHub 变更目录；双份并存仅以 SpecHub 版本为准，旧主仓副本仅 SpecHub 缺失时只读兜底"
            } else {
                "统一落盘至主业务仓变更目录（无外部 SpecHub 时回退主业务仓兜底）；双份并存仅以主业务仓版本为准"
            };
            md.push(format!(
                "- **多有效业务仓跨仓共享 `overall-design.md`**（{overall_target_note}）: `{}`",
                overall_target.display()
            ));
        } else {
            md.push(
                "- **单有效业务仓禁令**: 当前有效业务仓不足 2 个，**严禁生成 `overall-design.md`**（若变更目录仍残留旧 `overall-design.md`，将其有价值内容并入 `design.md` 后删除旧文件）。"
                    .to_string(),
            );
        }
        for (repo_name, repo_path) in &opts.effective_business_repos {
            let sub_dir = resolve_subrepo_change_dir(
                repo_path,
                change,
                opts.change_id.as_deref(),
            );
            md.push(format!(
                "- 业务仓 `{repo_name}` (`{}`):\n  - `{}`\n  - `{}/`\n  - `{}`\n  - `{}`",
                repo_path.display(),
                sub_dir.join("design.md").display(),
                sub_dir.join("specs").display(),
                sub_dir.join("tasks.md").display(),
                sub_dir.join("test-plan.md").display(),
            ));
        }
    }

    md.extend(load_repo_openspec_context_sections(
        Some(spec_root),
        &opts.effective_business_repos,
    ));

    let in_flight_clause = if opts.has_in_flight_tasks {
        let keys_desc = if opts.in_flight_task_keys.is_empty() {
            "（检测到活跃在途任务）".to_string()
        } else {
            opts.in_flight_task_keys.join("、")
        };
        format!(
            "**在途任务写锁降级保护（已触发）**：当前存在 `Doing` / `Review` 在途任务：`{keys_desc}`，**本次必须强制跳过 `tasks.md` 分组重排**（严禁修改或移动 `tasks.md` 任何分组与条目），仅整编其余文档并在最终汇报中显性说明已跳过 `tasks.md`。"
        )
    } else {
        "**在途任务写锁检查（派发前无在途，落盘前仍须复核）**：派发前未检测到 `Doing` / `Review` 在途任务；执行跨模块重排时仍必须严格保留全部既有非人工任务键、标题与 `[x]` 完成状态（仅允许按下方合法合并例外，在写前联查逐仓逐键核对 `arbiter-ctl spec status` 运行态为 `Todo`、磁盘未勾选（`[ ]`）且 `arbiter-ctl spec bug list`/`depends_on` 联查无外部任务依赖或缺陷引用后，收敛分散 `[人工验收]` 任务至文末 `## 人工验收`；任一核验缺失/冲突或运行态非 `Todo` 一律保留，不得仅凭磁盘 `[ ]` 判断（`Doing`/`Review` 也可是 `[ ]`））。".to_string()
    };

    let proposal_guard_clause = if opts.external_spec_hub_readonly {
        "**外部只读规范总仓 `proposal.md` 锁定保护**：`external_spec_hub_readonly = true`，**无论 `include_proposal` 取值如何均严禁改写外部总仓 `proposal.md`**（仅允许多有效业务仓共享 `overall-design.md` 等业务仓/全局方案文档整编）。"
    } else if !opts.include_proposal {
        "**`proposal.md` 默认锁定保护**：`include_proposal = false`，默认保持 `proposal.md` 原样不动。"
    } else {
        "**`proposal.md` 终态整编许可**：`include_proposal = true`，允许按终态融合整编 `proposal.md`，原地统一业务域规则与唯一 `## 验收标准` 表，去除补丁标签，并在文末保留唯一 `## 变更记录` 表格。"
    };

    let protected_keys_desc = if opts.protected_referenced_task_keys.is_empty() {
        "（无：当前未检测到被 `depends_on` 或缺陷 `related_task`/`fix_task_key` 引用的受保护任务键）".to_string()
    } else {
        format!("`{}`", opts.protected_referenced_task_keys.join("`、`"))
    };
    md.push(format!(
        "\n## 受保护引用任务键清单（`protected_referenced_task_keys`）\n\
         - 受保护引用任务键: {protected_keys_desc}\n\
         - 上述任务键被活跃 `depends_on` 或缺陷 `related_task` / `fix_task_key` 引用，**严禁删除、合并、改键或改写其标题**。"
    ));

    md.push(format!(
        "\n## 三项强制安全保护与 `tasks.md` 落盘守卫（必须严格遵守）\n\
         1. **既有任务保真、合法合并例外与无数字分组标题**：重排 `tasks.md` 时必须严格保护全部既有非人工任务键、标题与 `[x]` 状态，严禁改写或合并任何非人工任务键/标题与全部 `[x]`，严禁移动或改写 `Doing` / `Review` 在途任务所属分组与标题；**仅允许将按写前联查逐仓逐键核对 `arbiter-ctl spec status` 运行态为 `Todo`、磁盘未勾选（`[ ]`）、且不在 `protected_referenced_task_keys` 受保护引用清单中并已通过 `arbiter-ctl spec bug list`/`depends_on` 联查确认无外部任务依赖或缺陷引用的分散 `[人工验收]` 任务合法合并收敛至文末 `## 人工验收` 分组**（按核心业务域 1 或 3~5 条；任一运行态非 `Todo`、磁盘缺失/已勾选/条目缺失或联查缺失/冲突一律保留（fail-closed），不得仅凭磁盘 `[ ]` 判断（`Doing`/`Review` 也可是 `[ ]`））；跨历史编号任务按业务模块归并重排分组时，**分组标题必须采用无数字前缀的 `## <模块名>`**（避免触发 `@fission-ai/openspec` 的 `task-numbering` 告警）；\n\
         2. {in_flight_clause}\n\
         3. {proposal_guard_clause}\n\
         4. **落盘 `tasks.md` 前二次实时核验与同 `base_key`（`~2`/`~3`）相对顺序一致性守卫（fail-closed）**：\n\
            - 准备写入 `tasks.md` 前，必须串联执行 `arbiter-ctl spec status` 与 `arbiter-ctl spec bug list`，并复核当前活跃变更仍为 `{change}`（若活跃变更已切换则立即中止整编写入），且确认无新增 `Doing` / `Review` 在途任务（若发现新增在途任务则立即跳过 `tasks.md` 分组重排并显性汇报）；\n\
            - 写前必须二次读取最新磁盘 `tasks.md`，将排队或整编期间新增的任务键、新依赖/缺陷引用与新勾选的 `[x]` 合并保真，严禁按派发期旧快照整文件覆写；任一来源不可达或未核验条目一律按保留处理（fail-closed），禁止凭空删改；\n\
            - 严格保护 `protected_referenced_task_keys` 所列被 `depends_on` / 缺陷 `related_task` / `fix_task_key` 引用的条目；\n\
            - 按 `parse_tasks_markdown_str` 去重键规则（同 `base_key` 依出现顺序自动分配 `base_key`、`base_key~2`、`base_key~3`），严守相同 `base_key`（`~2` / `~3`）任务不因合并前序人工条目而塌缩为裸键，且相对出现顺序不变；若跨组重排或合并会改变同 `base_key` 任务的相对顺序并引发 `task_key` 漂移冲突，必须放弃该合并/移动相关任务或跳过 `tasks.md` 重排并显性汇报；\n\
         5. **`test-plan.md` 收敛为三层精简端到端骨架**：原地收敛为 `## 一、必测核心主路径（Smoke）`（1~3 条）、`## 二、按域精简专项回归`（按功能域聚合 8~15 条端到端用例）与文末唯一无编号 `## Bug 回归用例（测试反馈）` 四列表格，移除失效的旧→新编号对照表，严禁堆砌源码行号、内部函数/字段名或内部符号。"
    ));

    md.push(openspec_cohesive_doc_rules_section().to_string());
    md.push(openspec_design_skeleton_section().to_string());
    if is_multi_repo {
        md.push(openspec_overall_design_skeleton_section().to_string());
    }
    md.push(openspec_test_plan_skeleton_section().to_string());
    md.push(openspec_chinese_doc_constraints_section().to_string());
    md.push(
        "\n## 收尾校验与同步（必须执行）\n\
         - 整编完成后依次执行 `arbiter-ctl spec validate` 与 `arbiter-ctl spec sync-design`；\n\
         - 汇报整编前后各文档归并摘要（若触发在途跳过 `tasks.md`、同 `base_key` 冲突跳过或 `proposal.md` 只读锁定，必须显性写明）。"
            .to_string(),
    );

    let body = md.join("\n");
    arbiter_workspace::atomic_write_bytes(&prompt_path, body.as_bytes(), false)?;

    let protected_note = if opts.protected_referenced_task_keys.is_empty() {
        "受保护引用任务键: 无".to_string()
    } else {
        format!("受保护引用任务键 {} 项", opts.protected_referenced_task_keys.len())
    };
    let short_msg = format!(
        "[OpenSpec 按需文档整编 · Change: {change}]\n\
         请阅读完整整编指令 `{}`，在不丢失任务键/`[x]` 且严守三项安全保护的前提下将多轮修订文档融合为单一连贯终态（{}，{}，{}；仅允许按写前联查逐仓逐键核对 `arbiter-ctl spec status` 运行态为 `Todo`、磁盘未勾选且 `arbiter-ctl spec bug list`/`depends_on` 联查无外部依赖或缺陷引用后合法合并分散人工验收任务并收敛三层精简 test-plan）。\n\
         完成后请依次执行 `arbiter-ctl spec validate` 与 `arbiter-ctl spec sync-design` 并汇报摘要。",
        prompt_path.display(),
        if opts.has_in_flight_tasks {
            "存在在途任务：强制跳过 tasks.md 重排"
        } else {
            "写前联查 spec status / spec bug list 与同 base_key 相对顺序"
        },
        if opts.include_proposal && !opts.external_spec_hub_readonly {
            "含 proposal.md 终态整编"
        } else {
            "锁定不动 proposal.md"
        },
        protected_note
    );
    Ok((prompt_path, short_msg))
}

/// 聚合校验总仓与所有业务子仓 OpenSpec 变更合规性（支持 SpecHub 无 `specs/` 精准豁免）
pub fn validate_openspec_workspace_ex(
    targets: &[RepoValidateTarget],
) -> WorkspaceValidateReport {
    if targets.is_empty() {
        return WorkspaceValidateReport {
            all_ok: false,
            repo_reports: Vec::new(),
            merged_report: "未找到可校验的 OpenSpec 变更目录".to_string(),
        };
    }
    let mut all_ok = true;
    let mut repo_reports = Vec::with_capacity(targets.len());
    for t in targets {
        let change_dir = t
            .repo_path
            .join("openspec")
            .join("changes")
            .join(&t.change_dir_name);
        let specs_dir = change_dir.join("specs");
        let res = if t.is_spec_hub && collect_all_markdown_in(&specs_dir).is_empty() {
            validate_spec_hub_without_specs(&t.repo_path, &t.change_dir_name)
        } else {
            validate_openspec_change(&t.repo_path, &t.change_dir_name)
        };
        let warnings = check_openspec_doc_cohesion_warnings(&change_dir);
        match res {
            Ok((ok, mut raw_report)) => {
                if !ok {
                    all_ok = false;
                }
                if !warnings.is_empty() {
                    if !raw_report.is_empty() && !raw_report.ends_with('\n') {
                        raw_report.push('\n');
                    }
                    raw_report.push_str(&warnings.join("\n"));
                }
                repo_reports.push((t.repo_name.clone(), ok, raw_report));
            }
            Err(err) => {
                all_ok = false;
                let mut raw_report = err.to_string();
                if !warnings.is_empty() {
                    if !raw_report.is_empty() && !raw_report.ends_with('\n') {
                        raw_report.push('\n');
                    }
                    raw_report.push_str(&warnings.join("\n"));
                }
                repo_reports.push((t.repo_name.clone(), false, raw_report));
            }
        }
    }
    let merged_report = if repo_reports.len() == 1 {
        repo_reports[0].2.clone()
    } else {
        repo_reports
            .iter()
            .map(|(name, ok, report)| {
                let tag = if *ok { "通过" } else { "未通过" };
                format!("[{name}] ({tag})\n{report}")
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    WorkspaceValidateReport {
        all_ok,
        repo_reports,
        merged_report,
    }
}

/// 聚合校验总仓与所有业务子仓 OpenSpec 变更合规性（兼容旧签名，默认 `is_spec_hub = false`）
pub fn validate_openspec_workspace(
    roots: &[(String, PathBuf, String)],
) -> WorkspaceValidateReport {
    let targets: Vec<RepoValidateTarget> = roots
        .iter()
        .map(|(repo_name, repo_path, change_dir_name)| RepoValidateTarget {
            repo_name: repo_name.clone(),
            repo_path: repo_path.clone(),
            change_dir_name: change_dir_name.clone(),
            is_spec_hub: false,
        })
        .collect();
    validate_openspec_workspace_ex(&targets)
}

/// 归档已完成的 OpenSpec Change（支持 `--skip-specs` 与 `--no-validate`）
pub fn archive_openspec_change_ex(
    spec_root: &Path,
    change: &str,
    skip_specs: bool,
    no_validate: bool,
) -> Result<String> {
    let mut args = vec!["archive", change, "-y", "--no-color"];
    if skip_specs {
        args.push("--skip-specs");
    }
    if no_validate {
        args.push("--no-validate");
    }
    let out = run_openspec_cmd(spec_root, &args)?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !out.status.success() {
        bail!(
            "归档失败: {}",
            if stderr.is_empty() { stdout } else { stderr }
        );
    }
    Ok(if stdout.is_empty() {
        format!("已归档 {change}")
    } else {
        stdout
    })
}

/// 归档已完成的 OpenSpec Change
pub fn archive_openspec_change(spec_root: &Path, change: &str) -> Result<String> {
    archive_openspec_change_ex(spec_root, change, false, false)
}

fn archive_openspec_workspace_plan_with<F>(
    targets: &[RepoArchiveTarget],
    mut runner: F,
) -> WorkspaceArchiveReport
where
    F: FnMut(&RepoArchiveTarget, bool) -> Result<String>,
{
    if targets.is_empty() {
        return WorkspaceArchiveReport {
            all_ok: false,
            results: Vec::new(),
        };
    }

    let ordered: Vec<&RepoArchiveTarget> = targets
        .iter()
        .filter(|t| !t.is_spec_hub)
        .chain(targets.iter().filter(|t| t.is_spec_hub))
        .collect();

    let mut results = Vec::with_capacity(ordered.len());
    let mut all_ok = true;

    for target in ordered {
        let skip_specs = if target.skip_specs {
            true
        } else if target.is_spec_hub {
            let specs_dir = target
                .repo_path
                .join("openspec")
                .join("changes")
                .join(&target.change_dir_name)
                .join("specs");
            !specs_dir.is_dir()
        } else {
            false
        };

        match runner(target, skip_specs) {
            Ok(message) => results.push(RepoArchiveResult {
                repo_name: target.repo_name.clone(),
                change_dir_name: target.change_dir_name.clone(),
                is_spec_hub: target.is_spec_hub,
                ok: true,
                message,
                source_branch: None,
                archive_branch: None,
                knowledge_path: None,
                mr_url: None,
            }),
            Err(err) => {
                all_ok = false;
                results.push(RepoArchiveResult {
                    repo_name: target.repo_name.clone(),
                    change_dir_name: target.change_dir_name.clone(),
                    is_spec_hub: target.is_spec_hub,
                    ok: false,
                    message: err.to_string(),
                    source_branch: None,
                    archive_branch: None,
                    knowledge_path: None,
                    mr_url: None,
                });
                break;
            }
        }
    }

    WorkspaceArchiveReport { all_ok, results }
}

/// 按「全部业务子仓 -> 需求总仓 (SpecHub)」顺序串行归档；任一子仓失败立即中断并保护总仓
pub fn archive_openspec_workspace_plan(targets: &[RepoArchiveTarget]) -> WorkspaceArchiveReport {
    archive_openspec_workspace_plan_with(targets, |t, skip_specs| {
        archive_openspec_change_ex(&t.repo_path, &t.change_dir_name, skip_specs, false)
    })
}

fn git_commit_ref_sha(repo_dir: &Path, full_ref: &str) -> Option<String> {
    let target = format!("{full_ref}^{{commit}}");
    git_stdout_lines(repo_dir, &["rev-parse", "--verify", "--quiet", &target])
        .into_iter()
        .next()
        .filter(|s| !s.is_empty())
}

fn list_sorted_git_remotes(repo_dir: &Path) -> Vec<String> {
    let mut remotes = git_stdout_lines(repo_dir, &["remote"]);
    remotes.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    remotes.dedup();
    remotes
}

fn split_remote_branch_prefix(raw: &str, remotes: &[String]) -> Option<(String, String)> {
    for remote in remotes {
        if let Some(short) = raw
            .strip_prefix(remote.as_str())
            .and_then(|s| s.strip_prefix('/'))
            && !short.is_empty()
        {
            return Some((remote.clone(), short.to_string()));
        }
    }
    None
}

fn ensure_remote_branch_synced(
    repo_path: &Path,
    remote: &str,
    branch_short: &str,
) -> std::result::Result<String, String> {
    let heads_ref = format!("refs/heads/{branch_short}");
    let ls_out = Command::new("git")
        .arg("-C")
        .arg(repo_path)
        .args(["ls-remote", "--exit-code", "--heads", remote, &heads_ref])
        .output()
        .map_err(|e| format!("执行 git ls-remote {remote} 失败: {e}"))?;
    if !ls_out.status.success() {
        let detail = combine_cmd_output(&ls_out);
        if ls_out.status.code() == Some(2) || detail.is_empty() {
            return Err(format!(
                "远端 {remote} 不存在分支 {heads_ref}（或仅存在同名 Tag）"
            ));
        }
        return Err(format!("查询远端 {remote} 分支 {heads_ref} 失败: {detail}"));
    }

    let stdout = String::from_utf8_lossy(&ls_out.stdout);
    let Some(remote_sha) = stdout.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let sha = parts.next()?;
        let ref_name = parts.next()?;
        (ref_name == heads_ref).then(|| sha.to_string())
    }) else {
        return Err(format!(
            "远端 {remote} 未返回精确分支引用 {heads_ref}（可能仅存在同名 Tag）"
        ));
    };

    let tracking_ref = format!("refs/remotes/{remote}/{branch_short}");
    let local_sha = git_commit_ref_sha(repo_path, &tracking_ref);
    if local_sha.as_deref() != Some(remote_sha.as_str()) {
        let refspec = format!("+{heads_ref}:{tracking_ref}");
        let fetch_out = Command::new("git")
            .arg("-C")
            .arg(repo_path)
            .args(["fetch", remote, &refspec])
            .output()
            .map_err(|e| format!("执行 git fetch {remote} 失败: {e}"))?;
        if !fetch_out.status.success() {
            return Err(format!(
                "拉取远端基准分支 {remote}/{branch_short} 失败: {}",
                combine_cmd_output(&fetch_out)
            ));
        }
    }

    if git_commit_ref_sha(repo_path, &tracking_ref).is_none() {
        return Err(format!("远端跟踪引用 {tracking_ref} 无有效提交"));
    }
    Ok(tracking_ref)
}

/// 统一解析归档目标基准分支的来源类型与规范化短名
pub fn resolve_archive_target_base_branch(
    repo_path: &Path,
    target_base: Option<&str>,
    target_origin: Option<&BaseRefOrigin>,
) -> (Option<BaseRefOrigin>, String) {
    let is_git = repo_path.join(".git").exists();
    if let Some(raw) = target_base.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(origin) = target_origin {
            let short = match origin {
                BaseRefOrigin::Local => {
                    let stripped = raw.strip_prefix("local/").unwrap_or(raw);
                    normalize_branch_short_name(stripped, is_git.then_some(repo_path))
                }
                BaseRefOrigin::Remote { remote } => {
                    let prefix = format!("{remote}/");
                    let stripped = raw.strip_prefix(&prefix).unwrap_or(raw);
                    normalize_branch_short_name(stripped, is_git.then_some(repo_path))
                }
            };
            return (Some(origin.clone()), short);
        }

        if let Some(short) = raw.strip_prefix("refs/heads/") {
            return (Some(BaseRefOrigin::Local), short.to_string());
        }
        if let Some(rest) = raw.strip_prefix("refs/remotes/") {
            let remotes = if is_git {
                list_sorted_git_remotes(repo_path)
            } else {
                Vec::new()
            };
            if let Some((remote, short)) = split_remote_branch_prefix(rest, &remotes) {
                return (Some(BaseRefOrigin::Remote { remote }), short);
            }
            if let Some((remote, short)) = rest.split_once('/')
                && !remote.is_empty()
                && !short.is_empty()
            {
                return (
                    Some(BaseRefOrigin::Remote {
                        remote: remote.to_string(),
                    }),
                    short.to_string(),
                );
            }
            return (None, rest.to_string());
        }
        if let Some(short) = raw.strip_prefix("local/") {
            return (Some(BaseRefOrigin::Local), short.to_string());
        }

        let mut remotes = if is_git {
            list_sorted_git_remotes(repo_path)
        } else {
            Vec::new()
        };
        for fallback in ["origin", "upstream"] {
            if !remotes.iter().any(|r| r == fallback) {
                remotes.push(fallback.to_string());
            }
        }
        remotes.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        if let Some((remote, short)) = split_remote_branch_prefix(raw, &remotes) {
            return (Some(BaseRefOrigin::Remote { remote }), short);
        }

        if !is_git {
            return (Some(BaseRefOrigin::Local), raw.to_string());
        }
        let origin_ref = format!("refs/remotes/origin/{raw}");
        if git_commit_ref_sha(repo_path, &origin_ref).is_some() {
            return (
                Some(BaseRefOrigin::Remote {
                    remote: "origin".to_string(),
                }),
                raw.to_string(),
            );
        }
        let local_ref = format!("refs/heads/{raw}");
        if git_commit_ref_sha(repo_path, &local_ref).is_some() {
            return (Some(BaseRefOrigin::Local), raw.to_string());
        }
        let actual_remotes = list_sorted_git_remotes(repo_path);
        let mut matched_others = Vec::new();
        for r in &actual_remotes {
            if r == "origin" {
                continue;
            }
            let r_ref = format!("refs/remotes/{r}/{raw}");
            if git_commit_ref_sha(repo_path, &r_ref).is_some() {
                matched_others.push(r.clone());
            }
        }
        if matched_others.len() == 1 {
            return (
                Some(BaseRefOrigin::Remote {
                    remote: matched_others.into_iter().next().unwrap(),
                }),
                raw.to_string(),
            );
        }
        if actual_remotes.iter().any(|r| r == "origin") {
            return (
                Some(BaseRefOrigin::Remote {
                    remote: "origin".to_string(),
                }),
                raw.to_string(),
            );
        }
        return (Some(BaseRefOrigin::Local), raw.to_string());
    }

    if !is_git {
        return (Some(BaseRefOrigin::Local), "local".to_string());
    }
    let fallback = resolve_git_main_base_ref(repo_path);
    if fallback == "HEAD" {
        return (None, "HEAD".to_string());
    }
    let remotes = list_sorted_git_remotes(repo_path);
    if let Some((remote, short)) = split_remote_branch_prefix(&fallback, &remotes) {
        return (Some(BaseRefOrigin::Remote { remote }), short);
    }
    if let Some(short) = fallback.strip_prefix("origin/") {
        return (
            Some(BaseRefOrigin::Remote {
                remote: "origin".to_string(),
            }),
            short.to_string(),
        );
    }
    (Some(BaseRefOrigin::Local), fallback)
}

/// 精确探测仓库相对目标基准分支的领先提交数（支持非 Git 放行、纯本地分支与远端权威 SHA 核验）
pub fn probe_repo_commits_ahead_of_base(
    repo_path: &Path,
    target_base: Option<&str>,
    target_origin: Option<&BaseRefOrigin>,
    verify_remote_heads: bool,
) -> ArchiveBaseProbeResult {
    if !repo_path.join(".git").exists() {
        return ArchiveBaseProbeResult::NonGitLocal;
    }

    let (resolved_origin, target_short) =
        resolve_archive_target_base_branch(repo_path, target_base, target_origin);
    if target_short.is_empty() {
        return ArchiveBaseProbeResult::InvalidTarget {
            target: target_base.unwrap_or_default().to_string(),
            reason: "目标基准分支名称为空".to_string(),
        };
    }

    let base_ref = match resolved_origin {
        None => {
            if target_short == "HEAD" && target_base.is_none_or(|s| s.trim().is_empty()) {
                return if git_commit_ref_sha(repo_path, "HEAD").is_some() {
                    ArchiveBaseProbeResult::Valid {
                        base_ref: "HEAD".to_string(),
                        ahead_count: 0,
                    }
                } else {
                    ArchiveBaseProbeResult::InvalidTarget {
                        target: "HEAD".to_string(),
                        reason: "仓库尚无有效 HEAD 提交".to_string(),
                    }
                };
            }
            return ArchiveBaseProbeResult::InvalidTarget {
                target: target_short,
                reason: "无法解析目标基准分支来源".to_string(),
            };
        }
        Some(BaseRefOrigin::Local) => {
            let local_ref = format!("refs/heads/{target_short}");
            if git_commit_ref_sha(repo_path, &local_ref).is_none() {
                return ArchiveBaseProbeResult::InvalidTarget {
                    target: format!("local/{target_short}"),
                    reason: format!("本地分支 {local_ref} 不存在"),
                };
            }
            local_ref
        }
        Some(BaseRefOrigin::Remote { remote }) => {
            let display_target = format!("{remote}/{target_short}");
            if verify_remote_heads {
                match ensure_remote_branch_synced(repo_path, &remote, &target_short) {
                    Ok(remote_ref) => remote_ref,
                    Err(reason) => {
                        return ArchiveBaseProbeResult::InvalidTarget {
                            target: display_target,
                            reason,
                        };
                    }
                }
            } else {
                let remote_ref = format!("refs/remotes/{remote}/{target_short}");
                if git_commit_ref_sha(repo_path, &remote_ref).is_none() {
                    return ArchiveBaseProbeResult::InvalidTarget {
                        target: display_target,
                        reason: format!("本地跟踪引用 {remote_ref} 不存在"),
                    };
                }
                remote_ref
            }
        }
    };

    let range = format!("{base_ref}..HEAD");
    match git_stdout_lines(repo_path, &["rev-list", "--count", &range])
        .first()
        .and_then(|s| s.parse::<usize>().ok())
    {
        Some(ahead_count) => ArchiveBaseProbeResult::Valid {
            base_ref,
            ahead_count,
        },
        None => ArchiveBaseProbeResult::InvalidTarget {
            target: base_ref.clone(),
            reason: format!("计算 {range} 领先提交数失败"),
        },
    }
}

/// 判断仓库当前 HEAD 是否领先于默认主分支（用于识别未独立建立变更目录但参与编码的子仓）
pub fn repo_has_commits_ahead_of_default(repo_path: &Path) -> bool {
    matches!(
        probe_repo_commits_ahead_of_base(repo_path, None, None, false),
        ArchiveBaseProbeResult::Valid { ahead_count, .. } if ahead_count > 0
    )
}

/// 按「全部业务子仓 -> 需求总仓 (SpecHub)」顺序创建归档分支、沉淀规范知识、推送并自动创建 MR；
/// 任一仓失败立即中止并保护总仓
pub fn archive_openspec_workspace_with_branches(
    inputs: &[RepoArchiveBranchInput],
) -> WorkspaceArchiveReport {
    if inputs.is_empty() {
        return WorkspaceArchiveReport {
            all_ok: false,
            results: Vec::new(),
        };
    }

    let ordered: Vec<&RepoArchiveBranchInput> = inputs
        .iter()
        .filter(|i| !i.is_spec_hub)
        .chain(inputs.iter().filter(|i| i.is_spec_hub))
        .collect();

    let mut results = Vec::with_capacity(ordered.len());
    let mut all_ok = true;

    for input in ordered {
        match archive_openspec_repo_with_branch_and_mr(input) {
            Ok(res) => results.push(res),
            Err(err) => {
                all_ok = false;
                results.push(RepoArchiveResult {
                    repo_name: input.repo_name.clone(),
                    change_dir_name: input
                        .change_dir_name
                        .clone()
                        .unwrap_or_else(|| input.change_slug.clone()),
                    is_spec_hub: input.is_spec_hub,
                    ok: false,
                    message: format!("{err:#}"),
                    source_branch: None,
                    archive_branch: None,
                    knowledge_path: None,
                    mr_url: None,
                });
                break;
            }
        }
    }

    WorkspaceArchiveReport { all_ok, results }
}

/// 单仓完整归档流程：
/// 校验工作区干净 -> 拉取主分支与当前分支 -> 合并主分支到当前分支 ->
/// 创建 `openspec-archive/<原分支>` -> OpenSpec 归档与知识沉淀 -> 提交推送并创建 MR -> 切回原分支
pub fn archive_openspec_repo_with_branch_and_mr(
    input: &RepoArchiveBranchInput,
) -> Result<RepoArchiveResult> {
    let change_key = input
        .change_dir_name
        .as_deref()
        .unwrap_or(&input.change_slug)
        .to_string();

    if !input.repo_path.join(".git").exists() {
        let mut msg_parts = Vec::new();
        let mut archived_dir_rel = None;
        let ctx = collect_archive_knowledge_context(input, None, "local", "local");
        if let Some(dir_name) = input.change_dir_name.as_deref()
            && input
                .repo_path
                .join("openspec")
                .join("changes")
                .join(dir_name)
                .is_dir()
        {
            let eff_skip = input.skip_specs
                || !input
                    .repo_path
                    .join("openspec")
                    .join("changes")
                    .join(dir_name)
                    .join("specs")
                    .is_dir();
            let arch_msg = archive_openspec_change_ex(&input.repo_path, dir_name, eff_skip, false)?;
            msg_parts.push(arch_msg);
            archived_dir_rel = find_latest_archived_change_rel(&input.repo_path, dir_name);
            fill_archived_spec_tbd_purpose(
                &input.repo_path,
                &ctx.touched_caps,
                &ctx.title,
                &ctx.why_summary,
            );
        }
        let knowledge_rel =
            write_repo_knowledge_files(&input.repo_path, &ctx, archived_dir_rel.as_deref())?;
        msg_parts.push(format!("已写入本仓知识沉淀: {knowledge_rel}（非 Git 目录，已跳过分支与 MR）"));
        return Ok(RepoArchiveResult {
            repo_name: input.repo_name.clone(),
            change_dir_name: change_key,
            is_spec_hub: input.is_spec_hub,
            ok: true,
            message: msg_parts.join("\n"),
            source_branch: None,
            archive_branch: None,
            knowledge_path: Some(knowledge_rel),
            mr_url: None,
        });
    }

    // 1. 检查工作区必须干净，防止未提交改动混入归档分支
    let dirty = git_stdout_lines(&input.repo_path, &["status", "--porcelain"]);
    if !dirty.is_empty() {
        bail!(
            "仓库 {} 存在 {} 项未提交改动，请先提交或暂存后再执行归档",
            input.repo_name,
            dirty.len()
        );
    }

    let cur_branch = git_stdout_lines(&input.repo_path, &["rev-parse", "--abbrev-ref", "HEAD"])
        .into_iter()
        .next()
        .filter(|s| !s.is_empty() && s != "HEAD")
        .with_context(|| format!("仓库 {} 当前处于游离 HEAD 状态，无法创建归档分支", input.repo_name))?;

    let orig_branch = cur_branch
        .strip_prefix("openspec-archive/")
        .unwrap_or(&cur_branch)
        .to_string();
    if cur_branch != orig_branch {
        let local_orig_ref = format!("refs/heads/{orig_branch}");
        if git_ref_exists(&input.repo_path, &local_orig_ref) {
            run_git_raw_with_output(&input.repo_path, &["checkout", &orig_branch])?;
        } else {
            bail!(
                "仓库 {} 当前已在归档分支 {} 且本地原分支 {} 不存在，请先切回业务分支",
                input.repo_name,
                cur_branch,
                orig_branch
            );
        }
    }

    let (target_origin, default_short) = resolve_archive_target_base_branch(
        &input.repo_path,
        input.target_base_branch.as_deref(),
        input.target_base_origin.as_ref(),
    );
    if default_short.is_empty() {
        bail!("仓库 {} 目标基准分支名称为空", input.repo_name);
    }

    // 2. 解耦读基准核验与可写推送远端：
    //    - Local: 仅校验并合并 refs/heads/<target>，严禁 fetch/merge/push 至 origin
    //    - Remote: 先 ls-remote --heads 校验并精确 fetch 目标远端，推送仅走可写 origin
    let (main_ref, push_remote_info): (String, Option<(&'static str, String)>) =
        match &target_origin {
            Some(BaseRefOrigin::Local) => {
                let local_ref = format!("refs/heads/{default_short}");
                if git_commit_ref_sha(&input.repo_path, &local_ref).is_none() {
                    bail!("仓库 {} 本地基准分支 {} 不存在", input.repo_name, local_ref);
                }
                (local_ref, None)
            }
            Some(BaseRefOrigin::Remote { remote }) => {
                let remote_ref = ensure_remote_branch_synced(
                    &input.repo_path,
                    remote,
                    &default_short,
                )
                .map_err(|reason| anyhow::anyhow!("仓库 {} {reason}", input.repo_name))?;
                let origin_url =
                    git_stdout_lines(&input.repo_path, &["remote", "get-url", "origin"])
                        .into_iter()
                        .next()
                        .filter(|s| !s.is_empty());
                if let Some(url) = origin_url.as_deref() {
                    if remote == "origin" || orig_branch != default_short {
                        let fetch_cur = Command::new("git")
                            .arg("-C")
                            .arg(&input.repo_path)
                            .args(["fetch", "origin", &orig_branch])
                            .output();
                        if let Ok(out) = fetch_cur
                            && out.status.success()
                        {
                            let remote_cur = format!("refs/remotes/origin/{orig_branch}");
                            if git_ref_exists(&input.repo_path, &remote_cur) {
                                let remote_ref = format!("origin/{orig_branch}");
                                let merge_msg = format!(
                                    "chore(规范): 同步远端分支 {remote_ref} 至 {orig_branch}"
                                );
                                let merge_cur = Command::new("git")
                                    .arg("-C")
                                    .arg(&input.repo_path)
                                    .args(["merge", "--no-edit", "-m", &merge_msg, &remote_ref])
                                    .output()
                                    .context("执行 git merge 当前远端分支失败")?;
                                if !merge_cur.status.success() {
                                    let raw = combine_cmd_output(&merge_cur);
                                    let _ = Command::new("git")
                                        .arg("-C")
                                        .arg(&input.repo_path)
                                        .args(["merge", "--abort"])
                                        .output();
                                    bail!(
                                        "同步当前远端分支 origin/{orig_branch} 失败或发生冲突，已自动中止合并:\n{raw}"
                                    );
                                }
                            }
                        }
                    }
                    (remote_ref, Some(("origin", url.to_string())))
                } else {
                    (remote_ref, None)
                }
            }
            None => {
                if default_short != "HEAD" {
                    bail!(
                        "仓库 {} 目标基准分支来源无效: {}",
                        input.repo_name,
                        default_short
                    );
                }
                ("HEAD".to_string(), None)
            }
        };

    let should_merge_base = match &target_origin {
        Some(BaseRefOrigin::Local) => orig_branch != default_short,
        Some(BaseRefOrigin::Remote { .. }) => true,
        None => false,
    };
    if should_merge_base && git_ref_exists(&input.repo_path, &main_ref) {
        let merge_msg = format!("chore(规范): 合并主分支 {main_ref} 至 {orig_branch}");
        let merge_main = Command::new("git")
            .arg("-C")
            .arg(&input.repo_path)
            .args(["merge", "--no-edit", "-m", &merge_msg, &main_ref])
            .output()
            .context("执行 git merge 主分支失败")?;
        if !merge_main.status.success() {
            let raw = combine_cmd_output(&merge_main);
            let _ = Command::new("git")
                .arg("-C")
                .arg(&input.repo_path)
                .args(["merge", "--abort"])
                .output();
            bail!(
                "合并主分支 {main_ref} 到当前分支 {orig_branch} 失败或发生冲突，已自动中止合并:\n{raw}"
            );
        }
    }

    // 3. 基于合并后的当前分支创建归档分支 openspec-archive/<原分支>
    let archive_branch = if orig_branch == default_short {
        format!("openspec-archive/{}", input.change_slug)
    } else {
        format!("openspec-archive/{orig_branch}")
    };
    run_git_raw_with_output(
        &input.repo_path,
        &["checkout", "-B", &archive_branch, &orig_branch],
    )?;

    // 4. 在归档分支完成归档、知识沉淀、提交推送与创建 MR；若异常则回滚并切回原分支
    let work_res = archive_and_push_on_branch(
        input,
        &orig_branch,
        &archive_branch,
        &default_short,
        &main_ref,
        target_origin.as_ref(),
        push_remote_info
            .as_ref()
            .map(|(remote, url)| (*remote, url.as_str())),
    );

    match work_res {
        Ok((knowledge_rel, mr_url, message)) => {
            if let Err(err) = run_git_raw_with_output(&input.repo_path, &["checkout", &orig_branch])
            {
                bail!("归档分支已处理，但切回原分支 {orig_branch} 失败: {err:#}");
            }
            Ok(RepoArchiveResult {
                repo_name: input.repo_name.clone(),
                change_dir_name: change_key,
                is_spec_hub: input.is_spec_hub,
                ok: true,
                message,
                source_branch: Some(orig_branch),
                archive_branch: Some(archive_branch),
                knowledge_path: knowledge_rel,
                mr_url,
            })
        }
        Err(err) => {
            let _ = Command::new("git")
                .arg("-C")
                .arg(&input.repo_path)
                .args(["reset", "--hard", "HEAD"])
                .output();
            let _ = Command::new("git")
                .arg("-C")
                .arg(&input.repo_path)
                .args(["clean", "-fd", "--", "openspec/"])
                .output();
            let _ = Command::new("git")
                .arg("-C")
                .arg(&input.repo_path)
                .args(["checkout", &orig_branch])
                .output();
            Err(err)
        }
    }
}

struct ArchiveKnowledgeContext {
    change_key: String,
    repo_name: String,
    source_branch: String,
    archive_branch: String,
    date_ymd: String,
    title: String,
    why_summary: String,
    design_highlights: String,
    done_tasks: Vec<String>,
    total_tasks_cnt: usize,
    done_tasks_cnt: usize,
    commits: Vec<String>,
    diff_stat: String,
    diff_files: Vec<String>,
    touched_caps: Vec<String>,
    has_sql: bool,
    has_config: bool,
}

fn combine_cmd_output(out: &std::process::Output) -> String {
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    match (stdout.is_empty(), stderr.is_empty()) {
        (true, true) => String::new(),
        (false, true) => stdout,
        (true, false) => stderr,
        (false, false) => format!("{stdout}\n{stderr}"),
    }
}

fn run_git_raw_with_output(repo_dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .args(args)
        .output()
        .with_context(|| format!("执行 git {} 失败", args.join(" ")))?;
    let combined = combine_cmd_output(&out);
    if !out.status.success() {
        bail!(
            "git {} 执行失败 (exit {:?}): {}",
            args.join(" "),
            out.status.code(),
            combined
        );
    }
    Ok(combined)
}

fn today_ymd_openspec() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let local = secs + 8 * 3600;
    let days = local.div_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let dd = doy - (153 * mp + 2) / 5 + 1;
    let mm = if mp < 10 { mp + 3 } else { mp - 9 };
    let yyyy = (yoe as i64) + era * 400 + if mm <= 2 { 1 } else { 0 };
    format!("{yyyy:04}-{mm:02}-{dd:02}")
}

fn extract_markdown_section_or_lead(
    raw: &str,
    heading_keywords: &[&str],
    max_chars: usize,
) -> String {
    let mut lines = raw.lines().peekable();
    // 跳过 YAML frontmatter
    if lines.peek().is_some_and(|l| l.trim() == "---") {
        lines.next();
        for l in lines.by_ref() {
            if l.trim() == "---" {
                break;
            }
        }
    }
    let collected: Vec<&str> = lines.collect();
    if !heading_keywords.is_empty() {
        let mut capture = false;
        let mut out = Vec::new();
        for line in &collected {
            let trimmed = line.trim();
            if trimmed.starts_with("## ") || trimmed.starts_with("# ") {
                let heading_lower = trimmed.trim_start_matches('#').trim().to_ascii_lowercase();
                if capture {
                    break;
                }
                if heading_keywords
                    .iter()
                    .any(|kw| heading_lower.contains(&kw.to_ascii_lowercase()))
                {
                    capture = true;
                    continue;
                }
            } else if capture {
                out.push(*line);
            }
        }
        let sec = out.join("\n").trim().to_string();
        if !sec.is_empty() {
            return truncate_chars(&sec, max_chars);
        }
    }
    let fallback: Vec<&str> = collected
        .into_iter()
        .filter(|l| !l.trim_start().starts_with('#') && !l.trim().starts_with('|'))
        .take(24)
        .collect();
    truncate_chars(fallback.join("\n").trim(), max_chars)
}

fn collect_archive_knowledge_context(
    input: &RepoArchiveBranchInput,
    main_ref: Option<&str>,
    orig_branch: &str,
    archive_branch: &str,
) -> ArchiveKnowledgeContext {
    let change_key = input
        .change_dir_name
        .as_deref()
        .unwrap_or(&input.change_slug)
        .to_string();
    let change_dir = input
        .change_dir_name
        .as_deref()
        .map(|d| input.repo_path.join("openspec").join("changes").join(d));

    let local_prop = change_dir
        .as_ref()
        .map(|d| d.join("proposal.md"))
        .filter(|p| p.is_file());
    let prop_path = local_prop.or_else(|| input.hub_proposal_path.clone().filter(|p| p.is_file()));
    let prop_raw = prop_path
        .as_ref()
        .and_then(|p| fs::read_to_string(p).ok())
        .unwrap_or_default();
    let title = {
        let hint = extract_proposal_summary_from_str(&prop_raw);
        if hint.trim().is_empty() {
            change_key.clone()
        } else {
            hint
        }
    };
    let why_summary = extract_markdown_section_or_lead(
        &prop_raw,
        &["why", "背景", "目标", "变更说明", "需求概述"],
        1200,
    );

    let hub_change_dir = input
        .hub_proposal_path
        .as_ref()
        .and_then(|p| p.parent())
        .map(Path::to_path_buf);
    let hub_has_overall = hub_change_dir
        .as_ref()
        .is_some_and(|d| d.join("overall-design.md").is_file());
    let current_is_hub = change_dir
        .as_ref()
        .zip(hub_change_dir.as_ref())
        .is_some_and(|(c, h)| same_dir_path(c, h));
    let mut design_blocks = Vec::new();
    for (fname, label) in [
        ("overall-design.md", "全局架构方案"),
        ("design.md", "本仓技术方案"),
        ("design-constraints.md", "跨仓约束"),
    ] {
        if fname == "overall-design.md" && hub_has_overall && !current_is_hub {
            // 双份并存仅以 SpecHub 版本为权威，旧主仓副本不纳入整编/知识沉淀读取
            continue;
        }
        if let Some(d) = &change_dir {
            let p = d.join(fname);
            if p.is_file()
                && let Ok(raw) = fs::read_to_string(&p)
            {
                let sec = extract_markdown_section_or_lead(
                    &raw,
                    &["decisions", "方案", "接口", "数据库", "边界条件", "核心"],
                    900,
                );
                if !sec.is_empty() {
                    design_blocks.push(format!("### {label} (`{fname}`)\n{sec}"));
                }
            }
        }
    }
    let design_highlights = design_blocks.join("\n\n");

    let (done_tasks, done_tasks_cnt, total_tasks_cnt) = change_dir
        .as_ref()
        .map(|d| d.join("tasks.md"))
        .filter(|p| p.is_file())
        .map(|tp| {
            let items = parse_tasks_markdown(&tp);
            let total = items.len();
            let done_list: Vec<String> = items
                .iter()
                .filter(|t| t.done)
                .take(25)
                .map(|t| format!("- [x] {}", t.text))
                .collect();
            let done_cnt = items.iter().filter(|t| t.done).count();
            (done_list, done_cnt, total)
        })
        .unwrap_or_default();

    let mut touched_caps = Vec::new();
    if let Some(d) = &change_dir {
        let specs_dir = d.join("specs");
        if let Ok(entries) = fs::read_dir(&specs_dir) {
            for e in entries.flatten() {
                if e.path().is_dir() {
                    let cap = e.file_name().to_string_lossy().to_string();
                    if !cap.starts_with('.') {
                        touched_caps.push(cap);
                    }
                }
            }
        }
        touched_caps.sort();
    }

    let (commits, diff_stat, diff_files) = if let Some(mref) = main_ref {
        let log_range = format!("{mref}..HEAD");
        let commits = git_stdout_lines(
            &input.repo_path,
            &[
                "log",
                "--no-merges",
                "-n",
                "30",
                "--pretty=format:- %h %s",
                &log_range,
            ],
        );
        let diff_range = format!("{mref}...HEAD");
        let stat_lines = git_stdout_lines(
            &input.repo_path,
            &["diff", "--stat", &diff_range, "--", ".", ":(exclude)openspec"],
        );
        let diff_stat = stat_lines.join("\n");
        let mut files = git_stdout_lines(
            &input.repo_path,
            &[
                "-c",
                "core.quotepath=false",
                "diff",
                "--name-status",
                &diff_range,
                "--",
                ".",
                ":(exclude)openspec",
            ],
        );
        files.truncate(60);
        (commits, diff_stat, files)
    } else {
        (Vec::new(), String::new(), Vec::new())
    };

    ArchiveKnowledgeContext {
        change_key,
        repo_name: input.repo_name.clone(),
        source_branch: orig_branch.to_string(),
        archive_branch: archive_branch.to_string(),
        date_ymd: today_ymd_openspec(),
        title,
        why_summary,
        design_highlights,
        done_tasks,
        total_tasks_cnt,
        done_tasks_cnt,
        commits,
        diff_stat,
        diff_files,
        touched_caps,
        has_sql: change_dir.as_ref().is_some_and(|d| d.join("changes.sql").is_file()),
        has_config: change_dir
            .as_ref()
            .is_some_and(|d| d.join("config-changes.properties").is_file()),
    }
}

fn find_latest_archived_change_rel(repo_path: &Path, dir_name: &str) -> Option<String> {
    let arch_root = repo_path.join("openspec").join("changes").join("archive");
    let suffix = format!("-{dir_name}");
    let mut matched: Vec<String> = fs::read_dir(&arch_root)
        .ok()?
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|name| name == dir_name || name.ends_with(&suffix))
        .collect();
    matched.sort();
    matched
        .pop()
        .map(|name| format!("openspec/changes/archive/{name}"))
}

fn fill_archived_spec_tbd_purpose(
    repo_path: &Path,
    touched_caps: &[String],
    title: &str,
    why_summary: &str,
) {
    let purpose_text = if !title.trim().is_empty() {
        let brief = why_summary
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("");
        if brief.is_empty() {
            title.trim().to_string()
        } else {
            format!("{}：{}", title.trim(), truncate_chars(brief, 120))
        }
    } else {
        return;
    };
    for cap in touched_caps {
        let spec_path = repo_path
            .join("openspec")
            .join("specs")
            .join(cap)
            .join("spec.md");
        if !spec_path.is_file() {
            continue;
        }
        let Ok(content) = fs::read_to_string(&spec_path) else {
            continue;
        };
        if !content.contains("TBD - created by archiving change") {
            continue;
        }
        let updated: Vec<String> = content
            .lines()
            .map(|line| {
                if line.contains("TBD - created by archiving change") {
                    purpose_text.clone()
                } else {
                    line.to_string()
                }
            })
            .collect();
        let _ = fs::write(&spec_path, format!("{}\n", updated.join("\n")));
    }
}

fn write_repo_knowledge_files(
    repo_path: &Path,
    ctx: &ArchiveKnowledgeContext,
    archived_dir_rel: Option<&str>,
) -> Result<String> {
    let knowledge_dir = repo_path.join("openspec").join("knowledge");
    fs::create_dir_all(&knowledge_dir)
        .with_context(|| format!("创建知识沉淀目录失败: {}", knowledge_dir.display()))?;

    let doc_rel = format!("openspec/knowledge/{}.md", ctx.change_key);
    let doc_abs = repo_path.join(&doc_rel);
    let caps_text = if ctx.touched_caps.is_empty() {
        "无增量 capability".to_string()
    } else {
        ctx.touched_caps
            .iter()
            .map(|c| format!("`openspec/specs/{c}/spec.md`"))
            .collect::<Vec<_>>()
            .join("、")
    };

    let mut md = String::new();
    let _ = writeln!(md, "# {} 知识沉淀", ctx.title);
    let _ = writeln!(md);
    let _ = writeln!(md, "| 属性 | 内容 |");
    let _ = writeln!(md, "|------|------|");
    let _ = writeln!(md, "| 仓库 | `{}` |", ctx.repo_name);
    let _ = writeln!(md, "| 变更标识 | `{}` |", ctx.change_key);
    let _ = writeln!(md, "| 来源分支 | `{}` |", ctx.source_branch);
    let _ = writeln!(md, "| 归档分支 | `{}` |", ctx.archive_branch);
    let _ = writeln!(md, "| 归档日期 | {} |", ctx.date_ymd);
    if let Some(arch) = archived_dir_rel {
        let _ = writeln!(md, "| 归档变更目录 | `{arch}` |");
    }
    let _ = writeln!(md, "| 关联主规范 | {caps_text} |");
    let _ = writeln!(md);

    let _ = writeln!(md, "## 1. 需求背景与目标");
    if ctx.why_summary.trim().is_empty() {
        let _ = writeln!(md, "本仓库参与需求 `{}` 实现，详见来源分支提交与主仓提案。", ctx.change_key);
    } else {
        let _ = writeln!(md, "{}", ctx.why_summary.trim());
    }
    let _ = writeln!(md);

    let _ = writeln!(md, "## 2. 本仓实际实现变更");
    if !ctx.commits.is_empty() {
        let _ = writeln!(md, "### 提交记录");
        for c in &ctx.commits {
            let _ = writeln!(md, "{c}");
        }
        let _ = writeln!(md);
    }
    if !ctx.diff_files.is_empty() {
        let _ = writeln!(md, "### 核心改动文件清单");
        let _ = writeln!(md, "```text");
        for f in &ctx.diff_files {
            let _ = writeln!(md, "{f}");
        }
        let _ = writeln!(md, "```");
        if !ctx.diff_stat.trim().is_empty() {
            let _ = writeln!(md, "\n<details><summary>变更统计</summary>\n\n```text\n{}\n```\n</details>", ctx.diff_stat.trim());
        }
    } else if ctx.commits.is_empty() {
        let _ = writeln!(md, "本次归档相对主分支无额外业务代码提交（纯规范或文档沉淀）。");
    }
    let _ = writeln!(md);

    let _ = writeln!(md, "## 3. 技术方案与架构要点");
    if !ctx.design_highlights.trim().is_empty() {
        let _ = writeln!(md, "{}", ctx.design_highlights.trim());
    } else {
        let _ = writeln!(md, "以本仓实际提交代码与 `openspec/specs/` 为准。");
    }
    if ctx.has_sql || ctx.has_config {
        let mut extras = Vec::new();
        if ctx.has_sql {
            extras.push("`changes.sql`");
        }
        if ctx.has_config {
            extras.push("`config-changes.properties`");
        }
        let _ = writeln!(md, "\n- 附带变更配置/脚本：{}", extras.join("、"));
    }
    let _ = writeln!(md);

    let _ = writeln!(md, "## 4. 任务与验收沉淀");
    let _ = writeln!(
        md,
        "- 任务完成度：{}/{}",
        ctx.done_tasks_cnt, ctx.total_tasks_cnt
    );
    if !ctx.done_tasks.is_empty() {
        for t in &ctx.done_tasks {
            let _ = writeln!(md, "{t}");
        }
    }
    fs::write(&doc_abs, md)
        .with_context(|| format!("写入知识沉淀文档失败: {}", doc_abs.display()))?;

    // 更新 openspec/knowledge/INDEX.md
    let index_path = knowledge_dir.join("INDEX.md");
    let mut rows: Vec<String> = Vec::new();
    let needle = format!("`{}`", ctx.change_key);
    if index_path.is_file()
        && let Ok(existing) = fs::read_to_string(&index_path)
    {
        for line in existing.lines() {
            let t = line.trim();
            if t.starts_with('|')
                && !t.starts_with("| 归档日期")
                && !t.starts_with("|---")
                && !t.contains(&needle)
            {
                rows.push(t.to_string());
            }
        }
    }
    let safe_title = ctx.title.replace(['|', '\n', '\r'], " ");
    let new_row = format!(
        "| {} | `{}` | {} | `{}` | [查看](./{}.md) |",
        ctx.date_ymd, ctx.change_key, safe_title, ctx.archive_branch, ctx.change_key
    );
    rows.insert(0, new_row);

    let mut idx_buf = String::from(
        "# OpenSpec 知识沉淀索引\n\n\
         > 本目录随每次变更归档自动沉淀各仓库需求背景、代码实现映射与主规范索引（独立于 `openspec/specs/`）。\n\n\
         | 归档日期 | 变更标识 | 需求摘要 | 归档分支 | 知识文档 |\n\
         |---|---|---|---|---|\n",
    );
    for r in rows {
        idx_buf.push_str(&r);
        idx_buf.push('\n');
    }
    fs::write(&index_path, idx_buf)
        .with_context(|| format!("更新知识索引失败: {}", index_path.display()))?;

    Ok(doc_rel)
}

fn archive_and_push_on_branch(
    input: &RepoArchiveBranchInput,
    orig_branch: &str,
    archive_branch: &str,
    default_short: &str,
    main_ref: &str,
    target_origin: Option<&BaseRefOrigin>,
    push_remote_info: Option<(&str, &str)>,
) -> Result<(Option<String>, Option<String>, String)> {
    let ctx = collect_archive_knowledge_context(input, Some(main_ref), orig_branch, archive_branch);
    let mut msg_parts = Vec::new();
    let mut archived_dir_rel = None;

    if let Some(dir_name) = input.change_dir_name.as_deref()
        && input
            .repo_path
            .join("openspec")
            .join("changes")
            .join(dir_name)
            .is_dir()
    {
        let eff_skip = input.skip_specs
            || !input
                .repo_path
                .join("openspec")
                .join("changes")
                .join(dir_name)
                .join("specs")
                .is_dir();
        let arch_msg = archive_openspec_change_ex(&input.repo_path, dir_name, eff_skip, false)?;
        msg_parts.push(arch_msg);
        archived_dir_rel = find_latest_archived_change_rel(&input.repo_path, dir_name);
        fill_archived_spec_tbd_purpose(
            &input.repo_path,
            &ctx.touched_caps,
            &ctx.title,
            &ctx.why_summary,
        );
    }

    let knowledge_rel =
        write_repo_knowledge_files(&input.repo_path, &ctx, archived_dir_rel.as_deref())?;
    msg_parts.push(format!("知识沉淀: {knowledge_rel}"));

    // 仅提交 openspec/ 目录改动，严禁污染业务代码
    run_git_raw_with_output(&input.repo_path, &["add", "--", "openspec/"])?;
    let has_staged = Command::new("git")
        .arg("-C")
        .arg(&input.repo_path)
        .args(["diff", "--cached", "--quiet"])
        .status()
        .is_ok_and(|s| !s.success());
    if has_staged {
        let commit_title = format!("chore(规范): 归档 {}", ctx.change_key);
        let commit_body = format!(
            "来源分支: {orig_branch}\n归档分支: {archive_branch}\n知识沉淀: {knowledge_rel}"
        );
        run_git_raw_with_output(
            &input.repo_path,
            &["commit", "-m", &commit_title, "-m", &commit_body],
        )?;
    }

    let mut mr_url = None;
    match target_origin {
        Some(BaseRefOrigin::Local) => {
            msg_parts.push(format!(
                "纯本地基准归档（基准 local/{default_short}）：已创建本地归档分支 {archive_branch} 并完成提交，未推送远端 PR/MR"
            ));
        }
        Some(BaseRefOrigin::Remote { remote }) => {
            if let Some((push_remote, push_url)) = push_remote_info {
                let (mr, push_note) = push_and_create_mr(
                    &input.repo_path,
                    remote,
                    push_remote,
                    push_url,
                    orig_branch,
                    archive_branch,
                    default_short,
                    &ctx.change_key,
                    &knowledge_rel,
                )?;
                mr_url = mr;
                if !push_note.is_empty() {
                    msg_parts.push(push_note);
                }
            } else {
                msg_parts.push(format!(
                    "未配置可写远端 origin（目标基准 {remote}/{default_short}），已创建本地归档分支 {archive_branch}"
                ));
            }
        }
        None => {
            msg_parts.push(format!(
                "未检测到远端基准分支，已创建本地归档分支 {archive_branch}"
            ));
        }
    }

    Ok((Some(knowledge_rel), mr_url, msg_parts.join("\n")))
}

#[allow(clippy::too_many_arguments)]
fn push_and_create_mr(
    repo_path: &Path,
    target_remote: &str,
    push_remote: &str,
    push_url: &str,
    orig_branch: &str,
    archive_branch: &str,
    default_short: &str,
    change_key: &str,
    knowledge_rel: &str,
) -> Result<(Option<String>, String)> {
    let clean_one_line = |s: &str| {
        s.replace(['\r', '\n'], " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mr_title = clean_one_line(&format!("chore(规范): 归档 {change_key}"));
    let mr_desc = clean_one_line(&format!(
        "OpenSpec 自动归档与知识沉淀（来源分支: {orig_branch}，沉淀文档: {knowledge_rel}），请开发确认后合并至 {default_short}。"
    ));

    if target_remote != push_remote {
        // 跨 Fork 协同：严禁向只读上游 remote 推送，仅推送至可写 push_remote (origin)
        run_git_raw_with_output(repo_path, &["push", "-u", push_remote, archive_branch])?;
        let target_url = git_stdout_lines(repo_path, &["remote", "get-url", target_remote])
            .into_iter()
            .next()
            .filter(|s| !s.is_empty());
        let is_github = target_url
            .as_deref()
            .unwrap_or(push_url)
            .to_ascii_lowercase()
            .contains("github.com");

        if is_github {
            let upstream_slug = target_url.as_deref().and_then(parse_github_repo_slug);
            let fork_owner = parse_github_repo_slug(push_url).and_then(|slug| {
                slug.split('/')
                    .next()
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            });
            if let (Some(up_slug), Some(owner)) = (upstream_slug, fork_owner) {
                let head_ref = format!("{owner}:{archive_branch}");
                if let Some(gh_bin) = resolve_executable_in_env("gh")
                    && let Ok(pr_out) = Command::new(gh_bin)
                        .current_dir(repo_path)
                        .args([
                            "pr",
                            "create",
                            "--repo",
                            &up_slug,
                            "--base",
                            default_short,
                            "--head",
                            &head_ref,
                            "--title",
                            &mr_title,
                            "--body",
                            &mr_desc,
                        ])
                        .output()
                    && pr_out.status.success()
                {
                    let out_txt = combine_cmd_output(&pr_out);
                    let url = extract_mr_url_from_output(&out_txt);
                    return Ok((
                        url,
                        format!(
                            "已推送归档分支 {archive_branch} 至 {push_remote}，并向上游 {up_slug} 创建 PR"
                        ),
                    ));
                }
                let compare_url = format!(
                    "https://github.com/{up_slug}/compare/{default_short}...{head_ref}?expand=1"
                );
                return Ok((
                    Some(compare_url),
                    format!(
                        "已推送归档分支 {archive_branch} 至 {push_remote}（可点击跨 Fork 链接向上游 {target_remote}/{default_short} 创建 PR）"
                    ),
                ));
            }
            return Ok((
                None,
                format!(
                    "已推送归档分支 {archive_branch} 至 {push_remote}（未能解析跨 Fork 仓库信息，请手动向 {target_remote}/{default_short} 创建 PR）"
                ),
            ));
        }

        let mr_guide_url = target_url
            .as_deref()
            .and_then(parse_gitlab_web_base_url)
            .map(|web| {
                format!(
                    "{web}/-/merge_requests/new?merge_request[source_branch]={archive_branch}&merge_request[target_branch]={default_short}"
                )
            });
        return Ok((
            mr_guide_url,
            format!(
                "已推送归档分支 {archive_branch} 至 {push_remote}（跨 Fork 场景未向 {push_remote} 误建 MR，亦未推送至只读 {target_remote}；请向上游 {target_remote}/{default_short} 创建 MR）"
            ),
        ));
    }

    if !push_url.to_ascii_lowercase().contains("github.com") {
        let o_target = format!("merge_request.target={default_short}");
        let o_title = format!("merge_request.title={mr_title}");
        let o_desc = format!("merge_request.description={mr_desc}");
        let push_out = Command::new("git")
            .arg("-C")
            .arg(repo_path)
            .args([
                "push",
                "-u",
                push_remote,
                archive_branch,
                "-o",
                "merge_request.create",
                "-o",
                &o_target,
                "-o",
                &o_title,
                "-o",
                &o_desc,
            ])
            .output()
            .context("执行 git push 创建 MR 失败")?;
        let combined = combine_cmd_output(&push_out);
        if push_out.status.success() {
            let url = extract_mr_url_from_output(&combined);
            let note = match &url {
                Some(u) => format!("已推送归档分支 {archive_branch} 并创建 MR: {u}"),
                None => format!("已推送归档分支 {archive_branch} 并触发 MR 创建"),
            };
            return Ok((url, note));
        }
        let lower = combined.to_ascii_lowercase();
        if lower.contains("push option")
            || lower.contains("not supported")
            || lower.contains("unrecognized")
            || lower.contains("does not support")
        {
            run_git_raw_with_output(repo_path, &["push", "-u", push_remote, archive_branch])?;
            return Ok((
                None,
                format!(
                    "已推送归档分支 {archive_branch}（远端不支持 Git Push Options 自动创建 MR，请手动提单）"
                ),
            ));
        }
        bail!("推送归档分支 {archive_branch} 并创建 MR 失败:\n{combined}");
    }

    run_git_raw_with_output(repo_path, &["push", "-u", push_remote, archive_branch])?;
    let push_slug = parse_github_repo_slug(push_url);
    if let Some(gh_bin) = resolve_executable_in_env("gh") {
        let mut args: Vec<&str> = vec!["pr", "create"];
        if let Some(slug) = push_slug.as_deref() {
            args.push("--repo");
            args.push(slug);
        }
        args.extend([
            "--base",
            default_short,
            "--head",
            archive_branch,
            "--title",
            &mr_title,
            "--body",
            &mr_desc,
        ]);
        if let Ok(pr_out) = Command::new(gh_bin)
            .current_dir(repo_path)
            .args(&args)
            .output()
            && pr_out.status.success()
        {
            let out_txt = combine_cmd_output(&pr_out);
            let url = extract_mr_url_from_output(&out_txt);
            return Ok((
                url,
                format!("已推送归档分支 {archive_branch} 并创建 PR"),
            ));
        }
    }

    let compare_url = parse_github_compare_url(push_url, default_short, archive_branch);
    Ok((
        compare_url,
        format!("已推送归档分支 {archive_branch}（可点击链接创建 Pull Request）"),
    ))
}

fn extract_mr_url_from_output(text: &str) -> Option<String> {
    for token in text.split_whitespace() {
        let cleaned = token.trim_matches(|c: char| matches!(c, '<' | '>' | '"' | '\'' | ',' | ';'));
        if (cleaned.starts_with("https://") || cleaned.starts_with("http://"))
            && (cleaned.contains("merge_requests")
                || cleaned.contains("/pull/")
                || cleaned.contains("/compare/"))
        {
            return Some(cleaned.to_string());
        }
    }
    None
}

fn parse_github_repo_slug(remote_url: &str) -> Option<String> {
    let trimmed = remote_url.trim().trim_end_matches('/');
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed).trim_end_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    let pos = lower.find("github.com")?;
    let after = &trimmed[pos + "github.com".len()..];
    let slug = after
        .strip_prefix(':')
        .or_else(|| after.strip_prefix('/'))?
        .trim_matches('/');
    if slug.split('/').filter(|s| !s.is_empty()).count() >= 2 {
        Some(slug.to_string())
    } else {
        None
    }
}

fn parse_github_compare_url(
    origin_url: &str,
    default_short: &str,
    archive_branch: &str,
) -> Option<String> {
    let slug = parse_github_repo_slug(origin_url)?;
    Some(format!(
        "https://github.com/{slug}/compare/{default_short}...{archive_branch}?expand=1"
    ))
}

fn parse_gitlab_web_base_url(remote_url: &str) -> Option<String> {
    let trimmed = remote_url.trim().trim_end_matches('/');
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed).trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
    {
        let scheme = if trimmed.starts_with("https://") {
            "https"
        } else {
            "http"
        };
        let host_and_path = rest.rsplit_once('@').map(|(_, after)| after).unwrap_or(rest);
        if host_and_path.contains('/') {
            return Some(format!("{scheme}://{host_and_path}"));
        }
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("ssh://") {
        let host_and_path = rest.rsplit_once('@').map(|(_, after)| after).unwrap_or(rest);
        let (host_port, path) = host_and_path.split_once('/')?;
        let host = host_port.split(':').next().unwrap_or(host_port);
        if !host.is_empty() && !path.is_empty() {
            return Some(format!("https://{host}/{path}"));
        }
        return None;
    }
    if let Some((user_host, path)) = trimmed.split_once(':')
        && !user_host.contains('/')
        && !path.is_empty()
    {
        let host = user_host.rsplit_once('@').map(|(_, h)| h).unwrap_or(user_host);
        if !host.is_empty() {
            return Some(format!("https://{host}/{path}"));
        }
    }
    None
}

fn collect_fingerprint_dir_files(
    change_dir: &Path,
    files: &mut Vec<PathBuf>,
    include_overall: bool,
) {
    if !change_dir.is_dir() {
        return;
    }
    files.push(change_dir.join(".openspec.yaml"));
    files.push(change_dir.join("proposal.md"));
    if include_overall {
        files.push(change_dir.join("overall-design.md"));
    }
    files.push(change_dir.join("design.md"));
    files.push(change_dir.join("design-constraints.md"));
    files.push(change_dir.join("tasks.md"));
    files.push(change_dir.join("test-plan.md"));
    files.push(change_dir.join("changes.sql"));
    files.push(change_dir.join("config-changes.properties"));
    files.push(change_dir.join("config-changes.yaml"));
    files.extend(collect_all_markdown_in(&change_dir.join("specs")));
}

/// 计算指定 OpenSpec Change 及业务子仓变更目录的轻量级文件指纹（用于后台 1.5s 轮询自动感知变更）
pub fn compute_change_dir_fingerprint_multi(
    spec_root: &Path,
    change: &str,
    extra_change_dirs: &[PathBuf],
) -> u64 {
    let change_dir = spec_root.join("openspec").join("changes").join(change);
    let has_any_dir = change_dir.is_dir() || extra_change_dirs.iter().any(|d| d.is_dir());
    if !has_any_dir {
        return 0;
    }
    let mut files = Vec::new();
    let hub_has_overall = change_dir.join("overall-design.md").is_file();
    collect_fingerprint_dir_files(&change_dir, &mut files, true);
    let mut fallback_overall_used = false;
    for extra in extra_change_dirs {
        let include_overall = if hub_has_overall || fallback_overall_used {
            false
        } else if extra.join("overall-design.md").is_file() {
            fallback_overall_used = true;
            true
        } else {
            false
        };
        collect_fingerprint_dir_files(extra, &mut files, include_overall);
    }
    files.sort();
    files.dedup();

    let mut hash: u64 = 0xcbf29ce484222325;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
    };
    for p in files {
        let Ok(meta) = fs::metadata(&p) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        mix(p.to_string_lossy().as_bytes());
        let len = meta.len();
        let mtime_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        mix(&len.to_le_bytes());
        mix(&mtime_ms.to_le_bytes());
    }
    hash
}

/// 计算指定 OpenSpec Change 目录的轻量级文件指纹（单目录兼容入口）
pub fn compute_change_dir_fingerprint(spec_root: &Path, change: &str) -> u64 {
    compute_change_dir_fingerprint_multi(spec_root, change, &[])
}

/// v3 设计文档指纹版本前缀（仅纳入 `overall-design.md`、`design.md` 与 `specs/**/*.md`，排除 `proposal.md`、`tasks.md`、`test-plan.md` 与 `bugs/`）
pub const DESIGN_DOCS_FINGERPRINT_PREFIX: &str = "v3:";

/// 旧版 v2 设计文档指纹版本前缀（曾包含 `test-plan.md`）
pub const LEGACY_V2_DESIGN_DOCS_FINGERPRINT_PREFIX: &str = "v2:";

/// 判断持久化设计文档指纹是否属于旧版（未带 `v3:` 前缀，含无前缀 v1 与旧 `v2:`）格式
pub fn is_legacy_design_docs_fingerprint(fp: &str) -> bool {
    !fp.trim().is_empty() && !fp.starts_with(DESIGN_DOCS_FINGERPRINT_PREFIX)
}

/// 剥离 `overall-design.md` / `design.md` 末尾由 `cs-wiki` 回写的纯 Wiki 链接块（对不含 Wiki 尾部的文档零字节变更）
pub fn strip_trailing_wiki_link_block(content: &str) -> &str {
    let mut lines: Vec<(usize, &str)> = Vec::new();
    let mut offset = 0;
    for line in content.split_inclusive('\n') {
        let trimmed_line = line.trim_end_matches(['\r', '\n']);
        lines.push((offset, trimmed_line));
        offset += line.len();
    }
    if offset < content.len() {
        let tail = &content[offset..];
        lines.push((offset, tail.trim_end_matches(['\r', '\n'])));
    }

    let Some(url_idx) = lines.iter().rposition(|(_, l)| !l.trim().is_empty()) else {
        return content;
    };
    let url_trimmed = lines[url_idx].1.trim();
    if !(url_trimmed.starts_with("http://") || url_trimmed.starts_with("https://"))
        || url_trimmed.contains(char::is_whitespace)
    {
        return content;
    }
    if url_idx == 0 {
        return content;
    }
    let label_idx = url_idx - 1;
    let label_trimmed = lines[label_idx].1.trim();
    if label_trimmed != "技术文档 Wiki：" && label_trimmed != "技术文档 Wiki:" {
        return content;
    }
    let mut cut_idx = label_idx;
    while cut_idx > 0 && lines[cut_idx - 1].1.trim().is_empty() {
        cut_idx -= 1;
    }
    &content[..lines[cut_idx].0]
}

fn should_strip_wiki_tail_for_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name == "overall-design.md" || name == "design.md")
}

/// 严格查询路径元数据：仅把确认不存在（`NotFound`）视为缺失返回 `Ok(None)`，其余错误（如权限不足）向上传播
fn try_query_path_metadata(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("查询路径元数据失败: {}", path.display())),
    }
}

fn try_is_file_strict(path: &Path) -> Result<bool> {
    Ok(try_query_path_metadata(path)?.is_some_and(|meta| meta.is_file()))
}

fn try_is_dir_strict(path: &Path) -> Result<bool> {
    Ok(try_query_path_metadata(path)?.is_some_and(|meta| meta.is_dir()))
}

fn try_collect_markdown_recursive(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let entries = fs::read_dir(dir)
        .with_context(|| format!("读取设计文档目录失败: {}", dir.display()))?;
    for entry in entries {
        let entry = entry.with_context(|| format!("遍历设计文档目录失败: {}", dir.display()))?;
        let p = entry.path();
        if try_is_dir_strict(&p)? {
            try_collect_markdown_recursive(&p, out)?;
        } else if try_is_file_strict(&p)?
            && p.extension().and_then(|s| s.to_str()) == Some("md")
        {
            out.push(p);
        }
    }
    Ok(())
}

fn try_collect_markdown_rel_paths_in(
    base_dir: &Path,
    dir: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<()> {
    if !try_is_dir_strict(dir)? {
        return Ok(());
    }
    let mut paths = Vec::new();
    try_collect_markdown_recursive(dir, &mut paths)?;
    paths.sort();
    for path in paths {
        if try_is_file_strict(&path)?
            && let Ok(rel) = path.strip_prefix(base_dir)
        {
            out.push((rel.to_string_lossy().replace('\\', "/"), path));
        }
    }
    Ok(())
}

fn compute_effective_repo_docs_sha256(
    repo_change_dirs: &[(String, PathBuf)],
    spec_hub_change_dir: Option<&Path>,
    fixed_files: &[&str],
    prefix: Option<&str>,
    strip_wiki_tail: bool,
    primary_repo_name: Option<&str>,
) -> Option<String> {
    try_compute_effective_repo_docs_sha256(
        repo_change_dirs,
        spec_hub_change_dir,
        fixed_files,
        prefix,
        strip_wiki_tail,
        primary_repo_name,
    )
    .ok()
    .flatten()
}

fn try_compute_effective_repo_docs_sha256(
    repo_change_dirs: &[(String, PathBuf)],
    spec_hub_change_dir: Option<&Path>,
    fixed_files: &[&str],
    prefix: Option<&str>,
    strip_wiki_tail: bool,
    primary_repo_name: Option<&str>,
) -> Result<Option<String>> {
    let same_dir = |a: &Path, b: &Path| {
        let ca = fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
        let cb = fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
        ca == cb
    };
    // 双份并存唯一权威口径：多有效业务仓且 SpecHub 存在 overall-design.md 时，
    // 仅读取并统计 SpecHub 版本；SpecHub 缺失时仅回退有效主仓一份，绝不采纳其他子仓残留。
    let spec_hub_has_overall = match spec_hub_change_dir {
        Some(dir) => try_is_file_strict(&dir.join("overall-design.md"))?,
        None => false,
    };
    let primary_fallback_name: Option<String> = primary_repo_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            repo_change_dirs
                .iter()
                .find(|(_, dir)| !spec_hub_change_dir.is_some_and(|hub| same_dir(dir, hub)))
                .map(|(name, _)| name.clone())
        });
    let mut entries: Vec<(String, String, PathBuf)> = Vec::new();
    let mut spec_hub_overall_collected = false;
    let mut fallback_overall_collected = false;
    for (repo_name, dir) in repo_change_dirs {
        if !try_is_dir_strict(dir)? {
            continue;
        }
        let is_spec_hub_dir = spec_hub_change_dir.is_some_and(|hub| same_dir(dir, hub));
        for fixed in fixed_files {
            if *fixed == "overall-design.md" {
                let p = dir.join(fixed);
                if spec_hub_has_overall {
                    if is_spec_hub_dir && try_is_file_strict(&p)? {
                        entries.push((repo_name.clone(), (*fixed).to_string(), p));
                        spec_hub_overall_collected = true;
                    }
                } else if !is_spec_hub_dir && !fallback_overall_collected {
                    // 只读兜底仅采纳有效主仓，不采纳其他子仓残留
                    if primary_fallback_name.as_deref() == Some(repo_name.as_str()) {
                        fallback_overall_collected = true;
                        if try_is_file_strict(&p)? {
                            entries.push((repo_name.clone(), (*fixed).to_string(), p));
                        }
                    }
                }
                continue;
            }
            let p = dir.join(fixed);
            if try_is_file_strict(&p)? {
                entries.push((repo_name.clone(), (*fixed).to_string(), p));
            }
        }
        let mut spec_files = Vec::new();
        try_collect_markdown_rel_paths_in(dir, &dir.join("specs"), &mut spec_files)?;
        for (rel, p) in spec_files {
            entries.push((repo_name.clone(), rel, p));
        }
    }
    if spec_hub_has_overall
        && !spec_hub_overall_collected
        && let Some(hub_dir) = spec_hub_change_dir
    {
        let p = hub_dir.join("overall-design.md");
        if try_is_file_strict(&p)? {
            let root_name = hub_dir
                .parent()
                .and_then(|p| p.parent())
                .and_then(|p| p.parent())
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .unwrap_or("SpecHub")
                .to_string();
            entries.push((root_name, "overall-design.md".to_string(), p));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    entries.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    if entries.is_empty() {
        return Ok(None);
    }
    let mut payload = String::new();
    for (repo_name, rel_path, full_path) in entries {
        let bytes = fs::read(&full_path)
            .with_context(|| format!("读取设计文档失败: {}", full_path.display()))?;
        let raw_content = String::from_utf8_lossy(&bytes);
        let content = if strip_wiki_tail && should_strip_wiki_tail_for_path(&full_path) {
            strip_trailing_wiki_link_block(&raw_content)
        } else {
            raw_content.as_ref()
        };
        payload.push_str(&repo_name);
        payload.push('\0');
        payload.push_str(&rel_path);
        payload.push('\0');
        payload.push_str(content);
        payload.push('\0');
    }
    let hex = compute_sha256_hex(&payload);
    Ok(Some(match prefix {
        Some(pfx) => format!("{pfx}{hex}"),
        None => hex,
    }))
}

/// 计算有效业务仓 + SpecHub 变更目录的设计文档指纹（双份并存时仅统计 SpecHub `overall-design.md`）
pub fn compute_effective_design_docs_sha256(
    repo_change_dirs: &[(String, PathBuf)],
    spec_hub_change_dir: Option<&Path>,
) -> Option<String> {
    compute_effective_design_docs_sha256_with_primary(
        repo_change_dirs,
        spec_hub_change_dir,
        None,
    )
}

/// 带显式有效主仓名的设计文档指纹，SpecHub 缺失时只采信主仓副本
pub fn compute_effective_design_docs_sha256_with_primary(
    repo_change_dirs: &[(String, PathBuf)],
    spec_hub_change_dir: Option<&Path>,
    primary_repo_name: Option<&str>,
) -> Option<String> {
    try_compute_effective_design_docs_sha256_with_primary(
        repo_change_dirs,
        spec_hub_change_dir,
        primary_repo_name,
    )
    .ok()
    .flatten()
}

/// 严格计算有效设计文档指纹：目录无任何设计文档返回 `Ok(None)`，任意已发现文件读取失败返回 `Err`
pub fn try_compute_effective_design_docs_sha256_with_primary(
    repo_change_dirs: &[(String, PathBuf)],
    spec_hub_change_dir: Option<&Path>,
    primary_repo_name: Option<&str>,
) -> Result<Option<String>> {
    try_compute_effective_repo_docs_sha256(
        repo_change_dirs,
        spec_hub_change_dir,
        &["overall-design.md", "design.md"],
        Some(DESIGN_DOCS_FINGERPRINT_PREFIX),
        true,
        primary_repo_name,
    )
}

/// 按存量基线格式（v1 无前缀或旧 `v2:`）计算有效设计文档指纹（同样遵守 SpecHub 唯一权威口径）
pub fn compute_matching_legacy_effective_design_docs_sha256(
    repo_change_dirs: &[(String, PathBuf)],
    spec_hub_change_dir: Option<&Path>,
    baseline: &str,
) -> Option<String> {
    compute_matching_legacy_effective_design_docs_sha256_with_primary(
        repo_change_dirs,
        spec_hub_change_dir,
        baseline,
        None,
    )
}

/// 带显式有效主仓名的存量基线指纹匹配
pub fn compute_matching_legacy_effective_design_docs_sha256_with_primary(
    repo_change_dirs: &[(String, PathBuf)],
    spec_hub_change_dir: Option<&Path>,
    baseline: &str,
    primary_repo_name: Option<&str>,
) -> Option<String> {
    try_compute_matching_legacy_effective_design_docs_sha256_with_primary(
        repo_change_dirs,
        spec_hub_change_dir,
        baseline,
        primary_repo_name,
    )
    .ok()
    .flatten()
}

/// 严格匹配存量基线指纹：采集/读取失败返回 `Err`（调用方不得将其视为内容已变化），仅确认无文档时返回 `Ok(None)`
pub fn try_compute_matching_legacy_effective_design_docs_sha256_with_primary(
    repo_change_dirs: &[(String, PathBuf)],
    spec_hub_change_dir: Option<&Path>,
    baseline: &str,
    primary_repo_name: Option<&str>,
) -> Result<Option<String>> {
    if !is_legacy_design_docs_fingerprint(baseline) {
        return Ok(None);
    }
    if baseline.starts_with(LEGACY_V2_DESIGN_DOCS_FINGERPRINT_PREFIX) {
        try_compute_effective_repo_docs_sha256(
            repo_change_dirs,
            spec_hub_change_dir,
            &["overall-design.md", "design.md", "test-plan.md"],
            Some(LEGACY_V2_DESIGN_DOCS_FINGERPRINT_PREFIX),
            false,
            primary_repo_name,
        )
    } else {
        try_compute_effective_repo_docs_sha256(
            repo_change_dirs,
            spec_hub_change_dir,
            &["overall-design.md", "design.md", "tasks.md", "test-plan.md"],
            None,
            false,
            primary_repo_name,
        )
    }
}

/// 计算 OpenSpec 校验规范文档的内容 SHA-256（基于规范化绝对路径去重，排除 `tasks.md`、`bugs/` 与 `mtime`）
pub fn compute_validate_docs_sha256(
    spec_root: &Path,
    change: &str,
    extra_change_dirs: &[PathBuf],
) -> Option<String> {
    let hub_change_dir = spec_root.join("openspec").join("changes").join(change);
    let fixed_files = [
        ".openspec.yaml",
        "proposal.md",
        "overall-design.md",
        "design.md",
        "design-constraints.md",
        "test-plan.md",
        "changes.sql",
    ];
    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    let hub_has_overall = hub_change_dir.join("overall-design.md").is_file();
    let mut fallback_overall_used = false;
    for (dir_idx, dir) in std::iter::once(&hub_change_dir)
        .chain(extra_change_dirs.iter())
        .enumerate()
    {
        if !dir.is_dir() {
            continue;
        }
        let is_hub_dir = dir_idx == 0;
        let mut candidates: Vec<PathBuf> = Vec::new();
        for fixed in fixed_files {
            if fixed == "overall-design.md" && !is_hub_dir {
                if hub_has_overall || fallback_overall_used {
                    continue;
                }
                if dir.join(fixed).is_file() {
                    fallback_overall_used = true;
                }
            }
            candidates.push(dir.join(fixed));
        }
        if let Ok(read_dir) = fs::read_dir(dir) {
            for entry in read_dir.flatten() {
                let p = entry.path();
                if p.is_file()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|name| name.starts_with("config-changes."))
                {
                    candidates.push(p);
                }
            }
        }
        candidates.extend(collect_all_markdown_in(&dir.join("specs")));
        for p in candidates {
            if !p.is_file() {
                continue;
            }
            let canon = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
            let norm_key = canon.to_string_lossy().replace('\\', "/");
            entries.push((norm_key, canon));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries.dedup_by(|a, b| a.0 == b.0);
    if entries.is_empty() {
        return None;
    }

    let mut payload = String::new();
    let mut read_any = false;
    for (norm_key, path) in entries {
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        read_any = true;
        let raw_content = String::from_utf8_lossy(&bytes);
        let content = if should_strip_wiki_tail_for_path(&path) {
            strip_trailing_wiki_link_block(&raw_content)
        } else {
            raw_content.as_ref()
        };
        payload.push_str(&norm_key);
        payload.push('\0');
        payload.push_str(content);
        payload.push('\0');
    }
    if !read_any {
        return None;
    }
    Some(compute_sha256_hex(&payload))
}

/// Worktree 内单仓 OpenSpec 规范单元进度
#[derive(Debug, Clone)]
pub struct RepoSpecUnit {
    pub repo_name: String,
    pub repo_path: PathBuf,
    pub branch: String,
    pub is_spec_hub: bool,
    pub has_openspec: bool,
    pub change_slug: Option<String>,
    pub done_tasks: usize,
    pub total_tasks: usize,
    pub has_proposal: bool,
    pub has_design: bool,
    pub has_overall_design: bool,
}

/// SpecHub / 主干中尚未建立 Worktree 的待启动需求变更
#[derive(Debug, Clone)]
pub struct PendingHubChange {
    pub slug: String,
    pub spec_root: PathBuf,
    pub source_label: String,
    pub source_branch: Option<String>,
    pub has_proposal: bool,
    pub done_tasks: usize,
    pub total_tasks: usize,
    pub summary_hint: String,
}

/// 扫描 Worktree 内各个已挂载子仓的 OpenSpec 变更进度（兼容旧签名）
pub fn scan_worktree_spec_units(
    mounted_repos: &[(String, PathBuf, String, bool, Option<String>)],
    default_slug: Option<&str>,
) -> Vec<RepoSpecUnit> {
    scan_worktree_spec_units_ex(mounted_repos, default_slug, None)
}

/// 扫描 Worktree 内各个已挂载子仓的 OpenSpec 变更进度（支持传入 `change_id` 精确匹配 `<slug>-<change_id>`）
pub fn scan_worktree_spec_units_ex(
    mounted_repos: &[(String, PathBuf, String, bool, Option<String>)],
    default_slug: Option<&str>,
    change_id: Option<&str>,
) -> Vec<RepoSpecUnit> {
    let mut out = Vec::with_capacity(mounted_repos.len());
    for (repo_name, repo_path, branch, is_spec_hub, override_slug) in mounted_repos {
        let has_openspec = has_openspec_dir(repo_path);
        let slug = override_slug
            .as_deref()
            .or(default_slug)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mut done_tasks = 0usize;
        let mut total_tasks = 0usize;
        let mut has_proposal = false;
        let mut has_design = false;
        let mut has_overall_design = false;

        if has_openspec && let Some(s) = slug.as_deref() {
            let change_dir_opt = if *is_spec_hub {
                let direct = repo_path.join("openspec").join("changes").join(s);
                direct.is_dir().then_some(direct)
            } else {
                find_subrepo_change_dir(repo_path, s, change_id)
            };
            if let Some(change_dir) = change_dir_opt {
                has_proposal = change_dir.join("proposal.md").is_file();
                has_design = change_dir.join("design.md").is_file();
                has_overall_design = change_dir.join("overall-design.md").is_file();
                let tasks_p = change_dir.join("tasks.md");
                if tasks_p.is_file() {
                    let parsed = parse_tasks_markdown(&tasks_p);
                    total_tasks = parsed.len();
                    done_tasks = parsed.iter().filter(|t| t.done).count();
                }
            }
        }

        out.push(RepoSpecUnit {
            repo_name: repo_name.clone(),
            repo_path: repo_path.clone(),
            branch: branch.clone(),
            is_spec_hub: *is_spec_hub,
            has_openspec,
            change_slug: slug,
            done_tasks,
            total_tasks,
            has_proposal,
            has_design,
            has_overall_design,
        });
    }
    // 双份并存唯一权威口径：SpecHub 已有共享 overall-design.md 时，历史业务子仓遗留副本不纳入工件统计
    let hub_overall_slugs: HashSet<String> = out
        .iter()
        .filter(|u| u.is_spec_hub && u.has_overall_design)
        .filter_map(|u| u.change_slug.clone())
        .collect();
    if !hub_overall_slugs.is_empty() {
        for u in out.iter_mut() {
            if !u.is_spec_hub
                && u.has_overall_design
                && u.change_slug
                    .as_ref()
                    .is_some_and(|s| hub_overall_slugs.contains(s))
            {
                u.has_overall_design = false;
            }
        }
    }
    out
}

/// 扫描 SpecHub / 主干中尚未建立 Worktree 的待启动需求变更（按 slug 去重聚合）
pub fn scan_pending_hub_changes(
    spec_roots: &[(String, PathBuf)],
    existing_slugs: &HashSet<String>,
) -> Vec<PendingHubChange> {
    scan_pending_hub_changes_ex(spec_roots, existing_slugs, false)
}

/// 扫描 SpecHub / 主干及未合并分支中的待启动需求变更（可选先 `git fetch --prune origin`）
pub fn scan_pending_hub_changes_ex(
    spec_roots: &[(String, PathBuf)],
    existing_slugs: &HashSet<String>,
    fetch_remote: bool,
) -> Vec<PendingHubChange> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for (label, root) in spec_roots {
        let is_git_repo = root.join(".git").exists();
        let mut base_ref = "HEAD".to_string();
        let mut non_main_cur_branch: Option<String> = None;
        let mut base_slugs: Option<HashSet<String>> = None;

        if is_git_repo {
            if fetch_remote {
                let _ = Command::new("git")
                    .arg("-C")
                    .arg(root)
                    .args(["fetch", "--prune", "origin"])
                    .output();
            }
            base_ref = resolve_git_main_base_ref(root);
            let base_short = base_ref.strip_prefix("origin/").unwrap_or(&base_ref);
            let cur_branch = git_stdout_lines(root, &["rev-parse", "--abbrev-ref", "HEAD"])
                .into_iter()
                .next()
                .filter(|b| b != "HEAD");
            if let Some(cur) = cur_branch
                && cur != base_short
                && cur != base_ref
            {
                base_slugs = Some(git_branch_change_slugs(root, &base_ref));
                non_main_cur_branch = Some(cur);
            }
        }

        if has_openspec_dir(root) {
            for slug in scan_active_changes(root) {
                if existing_slugs.contains(&slug) || !seen.insert(slug.clone()) {
                    continue;
                }
                let change_dir = root.join("openspec").join("changes").join(&slug);
                let proposal_path = change_dir.join("proposal.md");
                let has_proposal = proposal_path.is_file();
                let summary_hint = if has_proposal {
                    extract_proposal_summary_hint(&proposal_path)
                } else {
                    String::new()
                };
                let tasks_path = change_dir.join("tasks.md");
                let (done_tasks, total_tasks) = if tasks_path.is_file() {
                    let items = parse_tasks_markdown(&tasks_path);
                    let done = items.iter().filter(|t| t.done).count();
                    (done, items.len())
                } else {
                    (0, 0)
                };
                let source_branch = match (&non_main_cur_branch, &base_slugs) {
                    (Some(cur), Some(b_slugs)) if !b_slugs.contains(&slug) => Some(cur.clone()),
                    _ => None,
                };
                out.push(PendingHubChange {
                    slug,
                    spec_root: root.clone(),
                    source_label: label.clone(),
                    source_branch,
                    has_proposal,
                    done_tasks,
                    total_tasks,
                    summary_hint,
                });
            }
        }

        if is_git_repo {
            if base_ref != "HEAD" {
                let b_slugs = base_slugs
                    .take()
                    .unwrap_or_else(|| git_branch_change_slugs(root, &base_ref));
                let mut sorted_base: Vec<String> = b_slugs.into_iter().collect();
                sorted_base.sort();
                for slug in sorted_base {
                    if existing_slugs.contains(&slug) || !seen.insert(slug.clone()) {
                        continue;
                    }
                    out.push(build_git_pending_change(
                        label, root, &base_ref, &slug, None,
                    ));
                }
            }
            scan_unmerged_git_pending_changes(
                label,
                root,
                &base_ref,
                existing_slugs,
                &mut seen,
                &mut out,
            );
        }
    }
    out
}

/// 扫描指定规范根目录中所有尚未合并到主干的本地/远端分支 OpenSpec 变更（自动排除当前工作树已存在的变更）
pub fn scan_unmerged_branch_changes_for_root(
    root: &Path,
    existing_disk_changes: &[String],
    fetch_remote: bool,
) -> Vec<PendingHubChange> {
    if !root.join(".git").exists() {
        return Vec::new();
    }
    if fetch_remote {
        let _ = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["fetch", "--prune", "origin"])
            .output();
    }
    let base_ref = resolve_git_main_base_ref(root);
    let mut seen: HashSet<String> = existing_disk_changes.iter().cloned().collect();
    let empty_existing: HashSet<String> = HashSet::new();
    let label = root
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("spec-root");
    let mut out = Vec::new();
    scan_unmerged_git_pending_changes(
        label,
        root,
        &base_ref,
        &empty_existing,
        &mut seen,
        &mut out,
    );
    out
}

fn git_ref_exists(repo_dir: &Path, git_ref: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .args(["rev-parse", "--verify", "--quiet", git_ref])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn resolve_git_main_base_ref(repo_dir: &Path) -> String {
    if let Some(origin_head) =
        git_stdout_lines(repo_dir, &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"])
            .into_iter()
            .next()
        && git_commit_ref_sha(repo_dir, &format!("refs/remotes/{origin_head}")).is_some()
    {
        return origin_head;
    }
    for (full_ref, display) in [
        ("refs/remotes/origin/master", "origin/master"),
        ("refs/remotes/origin/main", "origin/main"),
        ("refs/heads/master", "master"),
        ("refs/heads/main", "main"),
    ] {
        if git_commit_ref_sha(repo_dir, full_ref).is_some() {
            return display.to_string();
        }
    }
    "HEAD".to_string()
}

fn git_branch_change_slugs(repo_dir: &Path, git_ref: &str) -> HashSet<String> {
    git_stdout_lines(
        repo_dir,
        &["ls-tree", "--name-only", "-d", git_ref, "openspec/changes/"],
    )
    .into_iter()
    .filter_map(|entry| {
        let slug = entry.rsplit('/').next().unwrap_or(entry.as_str()).trim();
        if slug.is_empty()
            || slug == "changes"
            || slug == "archive"
            || slug.starts_with('.')
        {
            None
        } else {
            Some(slug.to_string())
        }
    })
    .collect()
}

fn git_stdout_lines(repo_dir: &Path, args: &[&str]) -> Vec<String> {
    let Ok(out) = Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .args(args)
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn git_show_file(repo_dir: &Path, git_ref: &str, rel_path: &str) -> Option<String> {
    let spec = format!("{git_ref}:{rel_path}");
    let out = Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .args(["show", &spec])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn build_git_pending_change(
    label: &str,
    root: &Path,
    git_ref: &str,
    slug: &str,
    source_branch: Option<String>,
) -> PendingHubChange {
    let prop_raw = git_show_file(
        root,
        git_ref,
        &format!("openspec/changes/{slug}/proposal.md"),
    );
    let has_proposal = prop_raw.is_some();
    let summary_hint = prop_raw
        .as_deref()
        .map(extract_proposal_summary_from_str)
        .unwrap_or_default();
    let (done_tasks, total_tasks) = git_show_file(
        root,
        git_ref,
        &format!("openspec/changes/{slug}/tasks.md"),
    )
    .map(|raw| {
        let items = parse_tasks_markdown_str(&raw);
        let done = items.iter().filter(|t| t.done).count();
        (done, items.len())
    })
    .unwrap_or((0, 0));

    PendingHubChange {
        slug: slug.to_string(),
        spec_root: root.to_path_buf(),
        source_label: label.to_string(),
        source_branch,
        has_proposal,
        done_tasks,
        total_tasks,
        summary_hint,
    }
}

fn scan_unmerged_git_pending_changes(
    label: &str,
    root: &Path,
    base_ref: &str,
    existing_slugs: &HashSet<String>,
    seen: &mut HashSet<String>,
    out: &mut Vec<PendingHubChange>,
) {
    let no_merged_arg = format!("--no-merged={base_ref}");
    let base_short = base_ref.strip_prefix("origin/").unwrap_or(base_ref);
    let raw_refs = git_stdout_lines(
        root,
        &[
            "for-each-ref",
            &no_merged_arg,
            "--sort=-committerdate",
            "--format=%(refname:short)",
            "refs/heads",
            "refs/remotes/origin",
        ],
    );
    let mut local_names: HashSet<String> = HashSet::new();
    let mut locals = Vec::new();
    let mut remotes = Vec::new();
    for r in raw_refs {
        if r == "HEAD"
            || r == "origin/HEAD"
            || r.ends_with("/HEAD")
            || r == base_ref
            || r == base_short
        {
            continue;
        }
        if let Some(short) = r.strip_prefix("origin/") {
            remotes.push((r.clone(), short.to_string()));
        } else {
            local_names.insert(r.clone());
            locals.push(r);
        }
    }
    let mut branches = locals;
    for (full, short) in remotes {
        if !local_names.contains(&short) {
            branches.push(full);
        }
    }
    branches.truncate(150);

    for branch in branches {
        let range = format!("{base_ref}...{branch}");
        let changed_files = git_stdout_lines(
            root,
            &[
                "-c",
                "core.quotepath=false",
                "diff",
                "--name-only",
                "--diff-filter=AMCR",
                &range,
                "--",
                "openspec/changes/",
            ],
        );
        let mut branch_slugs: Vec<String> = Vec::new();
        for path in changed_files {
            let Some(rest) = path.strip_prefix("openspec/changes/") else {
                continue;
            };
            let Some((slug, _)) = rest.split_once('/') else {
                continue;
            };
            let slug = slug.trim();
            if slug.is_empty()
                || slug == "changes"
                || slug == "archive"
                || slug.starts_with('.')
            {
                continue;
            }
            if !branch_slugs.iter().any(|s| s == slug) {
                branch_slugs.push(slug.to_string());
            }
        }
        for slug in branch_slugs {
            if existing_slugs.contains(&slug) || !seen.insert(slug.clone()) {
                continue;
            }
            out.push(build_git_pending_change(
                label,
                root,
                &branch,
                &slug,
                Some(branch.clone()),
            ));
        }
    }
}

/// 从 `proposal.md` 文件提取需求标题（调用摘要提取逻辑，非空返回 `Some`）
pub fn extract_proposal_title_from_file(proposal_path: &Path) -> Option<String> {
    let hint = extract_proposal_summary_hint(proposal_path);
    let trimmed = hint.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn strip_inline_markdown_markers(s: &str) -> String {
    let mut text = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open_bracket) = rest.find('[') {
        text.push_str(&rest[..open_bracket]);
        let after_open = &rest[open_bracket + 1..];
        if let Some(close_bracket) = after_open.find(']') {
            let label = &after_open[..close_bracket];
            let after_close = &after_open[close_bracket + 1..];
            if let Some(after_paren) = after_close.strip_prefix('(')
                && let Some(close_paren) = after_paren.find(')')
            {
                text.push_str(label);
                rest = &after_paren[close_paren + 1..];
                continue;
            }
        }
        text.push('[');
        rest = after_open;
    }
    text.push_str(rest);
    text.replace("**", "")
        .replace("__", "")
        .replace("~~", "")
        .replace('`', "")
}

/// 从需求文本/讨论上下文提取简洁中文首行作为 `proposal.md` H1（为空回退 `需求提案：<slug>`）
pub fn extract_chinese_proposal_title(input: &str, fallback_slug: &str) -> String {
    const MAX_TITLE_CHARS: usize = 60;
    let mut lines = input.lines().peekable();
    if lines.peek().is_some_and(|l| l.trim() == "---") {
        lines.next();
        for line in lines.by_ref() {
            if line.trim() == "---" {
                break;
            }
        }
    }

    let mut in_code_fence = false;
    for line in lines {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_code_fence = !in_code_fence;
            continue;
        }
        if in_code_fence
            || trimmed.is_empty()
            || trimmed.starts_with("<!--")
            || trimmed == "---"
            || trimmed == "***"
            || trimmed == "___"
            || trimmed.starts_with('|')
        {
            continue;
        }
        let mut s = trimmed.trim_start_matches(['#', '-', '*', '>', ' ']).trim();
        for _ in 0..2 {
            for prefix in ["[ ]", "[x]", "[X]"] {
                if let Some(rest) = s.strip_prefix(prefix) {
                    s = rest.trim_start();
                }
            }
            let digit_len = s.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digit_len > 0 {
                let after_digits = &s[digit_len..];
                if let Some(rest) = after_digits
                    .strip_prefix(". ")
                    .or_else(|| after_digits.strip_prefix(") "))
                    .or_else(|| after_digits.strip_prefix('、'))
                {
                    s = rest.trim_start();
                }
            }
        }
        let cleaned = strip_inline_markdown_markers(s);
        let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut title = collapsed.trim();
        for suffix in ["产品需求文档", "PRD"] {
            if let Some(stripped) = title.strip_suffix(suffix) {
                title = stripped.trim_end_matches(|c: char| {
                    c.is_whitespace() || matches!(c, '-' | '—' | '·' | ':' | '：' | '|')
                });
            }
        }
        let lower = title.to_ascii_lowercase();
        if title.is_empty()
            || matches!(
                lower.as_str(),
                "proposal"
                    | "why"
                    | "what changes"
                    | "overview"
                    | "summary"
                    | "background"
                    | "change proposal"
                    | "版本与变更记录"
                    | "变更记录"
                    | "变更简述"
            )
        {
            continue;
        }
        return if title.chars().count() > MAX_TITLE_CHARS {
            let head: String = title.chars().take(MAX_TITLE_CHARS).collect();
            format!("{head}…")
        } else {
            title.to_string()
        };
    }

    format!("需求提案：{fallback_slug}")
}

fn extract_proposal_summary_hint(proposal_path: &Path) -> String {
    let Ok(raw) = fs::read_to_string(proposal_path) else {
        return String::new();
    };
    extract_proposal_summary_from_str(&raw)
}

fn extract_proposal_summary_from_str(raw: &str) -> String {
    let body = strip_proposal_version_header(raw);
    let mut lines = body.lines().peekable();
    if lines.peek().is_some_and(|l| l.trim() == "---") {
        lines.next();
        for line in lines.by_ref() {
            if line.trim() == "---" {
                break;
            }
        }
    }

    let mut in_code_fence = false;
    let mut first_body: Option<String> = None;

    for line in lines {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_code_fence = !in_code_fence;
            continue;
        }
        if in_code_fence
            || trimmed.is_empty()
            || trimmed.starts_with("<!--")
            || trimmed == "---"
            || trimmed == "***"
            || trimmed == "___"
            || trimmed.starts_with('|')
        {
            continue;
        }
        if let Some(h1_raw) = trimmed.strip_prefix("# ") {
            let mut title = h1_raw.trim();
            for suffix in ["产品需求文档", "PRD"] {
                if let Some(stripped) = title.strip_suffix(suffix) {
                    title = stripped.trim_end_matches(|c: char| {
                        c.is_whitespace() || matches!(c, '-' | '—' | '·' | ':' | '：' | '|')
                    });
                }
            }
            let lower = title.to_ascii_lowercase();
            if !title.is_empty()
                && !matches!(
                    lower.as_str(),
                    "proposal"
                        | "why"
                        | "overview"
                        | "summary"
                        | "background"
                        | "change proposal"
                )
            {
                return truncate_chars(title, 72);
            }
            continue;
        }
        if trimmed.starts_with('#') {
            continue;
        }
        if first_body.is_none() {
            let cleaned = trimmed
                .trim_start_matches('>')
                .trim()
                .trim_start_matches("- ")
                .trim_start_matches("* ")
                .trim();
            if cleaned.is_empty() || cleaned.starts_with('#') || cleaned.starts_with('|') {
                continue;
            }
            first_body = Some(truncate_chars(cleaned, 72));
        }
    }

    first_body.unwrap_or_default()
}

/// OpenSpec CLI 生命周期管理自定义配置（持久化于 ~/.arbiter/openspec-cli.json）
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpenSpecCliConfig {
    #[serde(default)]
    pub install_cmd: Option<String>,
    #[serde(default)]
    pub upgrade_cmd: Option<String>,
    #[serde(default)]
    pub uninstall_cmd: Option<String>,
    #[serde(default)]
    pub npm_registry: Option<String>,
}

/// OpenSpec CLI 本地状态与环境探测快照
#[derive(Debug, Clone, Default)]
pub struct OpenSpecCliStatus {
    pub installed: bool,
    pub bin_path: Option<PathBuf>,
    pub current_version: Option<String>,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub install_source: String,
    pub node_path: Option<PathBuf>,
    pub node_version: Option<String>,
    pub pkg_manager: Option<String>,
}

fn openspec_cli_config_path(arbiter_home: &Path) -> PathBuf {
    arbiter_home.join("openspec-cli.json")
}

pub fn load_openspec_cli_config(arbiter_home: &Path) -> OpenSpecCliConfig {
    let path = openspec_cli_config_path(arbiter_home);
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

pub fn save_openspec_cli_config(arbiter_home: &Path, cfg: &OpenSpecCliConfig) -> Result<()> {
    fs::create_dir_all(arbiter_home)?;
    let raw = serde_json::to_string_pretty(cfg)?;
    fs::write(openspec_cli_config_path(arbiter_home), raw)?;
    Ok(())
}

fn run_capture_with_timeout(bin: &Path, args: &[&str], timeout_ms: u64) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if let Ok(joined) = std::env::join_paths(collect_search_paths()) {
        cmd.env("PATH", joined);
    }
    let mut child = cmd.spawn().ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if start.elapsed() >= Duration::from_millis(timeout_ms) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(_) => return None,
        }
    }
    let out = child.wait_with_output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn detect_openspec_install_source(bin_path: &Path) -> String {
    let canon = fs::canonicalize(bin_path).unwrap_or_else(|_| bin_path.to_path_buf());
    let combined = format!(
        "{} {}",
        bin_path.to_string_lossy().to_ascii_lowercase(),
        canon.to_string_lossy().to_ascii_lowercase()
    );
    if combined.contains("pnpm") {
        "pnpm".to_string()
    } else if combined.contains(".bun") || combined.contains("/bun/") {
        "bun".to_string()
    } else if combined.contains("node_modules") || combined.contains("npm") {
        "npm".to_string()
    } else {
        "unknown".to_string()
    }
}

fn detect_node_pkg_manager(preferred: Option<&str>) -> Option<(String, PathBuf)> {
    let mut order: Vec<&str> = Vec::new();
    if let Some(pref) = preferred
        && matches!(pref, "npm" | "pnpm" | "bun")
    {
        order.push(pref);
    }
    for cand in ["npm", "pnpm", "bun"] {
        if !order.contains(&cand) {
            order.push(cand);
        }
    }
    for name in order {
        if let Some(p) = resolve_executable_in_env(name) {
            return Some((name.to_string(), p));
        }
    }
    None
}

/// 探测本机 OpenSpec CLI 安装状态、安装源、Node 环境与可选远端最新版本
pub fn probe_openspec_cli_status(check_remote: bool) -> OpenSpecCliStatus {
    let bin_path = resolve_executable_in_env("openspec");
    let installed = bin_path.is_some();
    let install_source = bin_path
        .as_deref()
        .map(detect_openspec_install_source)
        .unwrap_or_else(|| "unknown".to_string());
    let current_version = bin_path
        .as_deref()
        .and_then(|b| run_capture_with_timeout(b, &["--version"], 3000))
        .and_then(|raw| extract_clean_version(&raw).or(Some(raw)));

    let node_path = resolve_executable_in_env("node");
    let node_version = node_path
        .as_deref()
        .and_then(|b| run_capture_with_timeout(b, &["-v"], 2000))
        .and_then(|raw| extract_clean_version(&raw).or(Some(raw)));

    let preferred_mgr = (install_source != "unknown").then_some(install_source.as_str());
    let pkg_mgr_info = detect_node_pkg_manager(preferred_mgr);
    let pkg_manager = pkg_mgr_info
        .as_ref()
        .map(|(_, p)| p.to_string_lossy().to_string());

    let latest_version = if check_remote {
        let npm_bin = resolve_executable_in_env("npm");
        npm_bin
            .as_deref()
            .and_then(|b| {
                run_capture_with_timeout(b, &["view", "@fission-ai/openspec", "version"], 5000)
            })
            .and_then(|raw| extract_clean_version(&raw))
    } else {
        None
    };

    let update_available = match (&current_version, &latest_version) {
        (Some(cur), Some(lat)) => is_remote_version_newer(cur, lat),
        _ => false,
    };

    OpenSpecCliStatus {
        installed,
        bin_path,
        current_version,
        latest_version,
        update_available,
        install_source,
        node_path,
        node_version,
        pkg_manager,
    }
}

fn quote_shell_arg(s: &str) -> String {
    if s.contains(' ') {
        format!("\"{s}\"")
    } else {
        s.to_string()
    }
}

fn build_registry_flag(cfg: &OpenSpecCliConfig) -> String {
    cfg.npm_registry
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|r| format!(" --registry={}", quote_shell_arg(r)))
        .unwrap_or_default()
}

pub fn resolve_openspec_install_cmd(
    cfg: &OpenSpecCliConfig,
    status: &OpenSpecCliStatus,
) -> Result<String> {
    if let Some(custom) = cfg
        .install_cmd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Ok(custom.to_string());
    }
    let mgr_path = status
        .pkg_manager
        .clone()
        .or_else(|| {
            detect_node_pkg_manager(None).map(|(_, p)| p.to_string_lossy().to_string())
        })
        .context("未检测到 Node 包管理器 (npm / pnpm / bun)，请先安装 Node.js")?;
    let mgr_name = Path::new(&mgr_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("npm")
        .to_ascii_lowercase();
    let reg = build_registry_flag(cfg);
    let mgr_quoted = quote_shell_arg(&mgr_path);
    Ok(match mgr_name.as_str() {
        "pnpm" => format!("{mgr_quoted} add -g @fission-ai/openspec@latest{reg}"),
        "bun" => format!("{mgr_quoted} add -g @fission-ai/openspec@latest{reg}"),
        _ => format!("{mgr_quoted} install -g @fission-ai/openspec@latest{reg}"),
    })
}

pub fn resolve_openspec_upgrade_cmd(
    cfg: &OpenSpecCliConfig,
    status: &OpenSpecCliStatus,
) -> Result<String> {
    if let Some(custom) = cfg
        .upgrade_cmd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Ok(custom.to_string());
    }
    let pref = (status.install_source != "unknown").then_some(status.install_source.as_str());
    let mgr_path = detect_node_pkg_manager(pref)
        .map(|(_, p)| p.to_string_lossy().to_string())
        .or_else(|| status.pkg_manager.clone())
        .context("未检测到 Node 包管理器 (npm / pnpm / bun)")?;
    let mgr_name = Path::new(&mgr_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("npm")
        .to_ascii_lowercase();
    let reg = build_registry_flag(cfg);
    let mgr_quoted = quote_shell_arg(&mgr_path);
    Ok(match mgr_name.as_str() {
        "pnpm" => format!("{mgr_quoted} add -g @fission-ai/openspec@latest{reg}"),
        "bun" => format!("{mgr_quoted} add -g @fission-ai/openspec@latest{reg}"),
        _ => format!("{mgr_quoted} install -g @fission-ai/openspec@latest{reg}"),
    })
}

pub fn resolve_openspec_uninstall_cmd(
    cfg: &OpenSpecCliConfig,
    status: &OpenSpecCliStatus,
) -> Result<String> {
    if let Some(custom) = cfg
        .uninstall_cmd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Ok(custom.to_string());
    }
    let pref = (status.install_source != "unknown").then_some(status.install_source.as_str());
    let mgr_path = detect_node_pkg_manager(pref)
        .map(|(_, p)| p.to_string_lossy().to_string())
        .or_else(|| status.pkg_manager.clone())
        .context("未检测到 Node 包管理器 (npm / pnpm / bun)")?;
    let mgr_name = Path::new(&mgr_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("npm")
        .to_ascii_lowercase();
    let mgr_quoted = quote_shell_arg(&mgr_path);
    Ok(match mgr_name.as_str() {
        "pnpm" => format!("{mgr_quoted} remove -g @fission-ai/openspec"),
        "bun" => format!("{mgr_quoted} remove -g @fission-ai/openspec"),
        _ => format!("{mgr_quoted} uninstall -g @fission-ai/openspec"),
    })
}

fn truncate_chars(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        s.to_string()
    } else {
        let head: String = s.chars().take(max).collect();
        format!("{head}\n…(已截断)")
    }
}

/// `proposal.md` 标准化版本头解析结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalVersionInfo {
    pub version: u32,
    pub has_header: bool,
    pub history: Vec<(u32, String)>,
}

fn parse_proposal_version_comment(line: &str) -> Option<u32> {
    let trimmed = line.trim();
    let inner = trimmed.strip_prefix("<!--")?.strip_suffix("-->")?.trim();
    let val = inner.strip_prefix("arbiter:proposal-version:")?.trim();
    let digits = val
        .strip_prefix('v')
        .or_else(|| val.strip_prefix('V'))?
        .trim();
    digits.parse::<u32>().ok()
}

fn parse_version_history_item(line: &str) -> Option<(u32, String)> {
    let trimmed = line.trim();
    let after_bullet = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))?
        .trim_start();
    let rest = after_bullet
        .strip_prefix("`v")
        .or_else(|| after_bullet.strip_prefix("`V"))?;
    let tick_end = rest.find('`')?;
    let ver = rest[..tick_end].trim().parse::<u32>().ok()?;
    let after_tick = rest[tick_end + 1..].trim_start();
    let desc = after_tick
        .strip_prefix(':')
        .or_else(|| after_tick.strip_prefix('：'))?
        .trim()
        .to_string();
    Some((ver, desc))
}

fn is_version_block_metadata_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return true;
    }
    let after_bullet = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .map(str::trim_start);
    if let Some(b) = after_bullet
        && (b.starts_with("**当前版本**") || b.starts_with("**变更简述**"))
    {
        return true;
    }
    parse_version_history_item(trimmed).is_some()
}

fn parse_markdown_table_cells(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim();
    if !trimmed.starts_with('|') {
        return None;
    }
    let inner = trimmed.strip_prefix('|')?.strip_suffix('|').unwrap_or(trimmed.strip_prefix('|')?);
    let cells: Vec<String> = inner.split('|').map(|c| c.trim().to_string()).collect();
    if cells.len() < 2 {
        return None;
    }
    Some(cells)
}

fn is_markdown_table_separator(cells: &[String]) -> bool {
    !cells.is_empty()
        && cells.iter().all(|c| {
            let s = c.trim();
            !s.is_empty() && s.contains('-') && s.chars().all(|ch| ch == '-' || ch == ':' || ch.is_whitespace())
        })
}

fn parse_table_version_number(cell: &str) -> Option<u32> {
    let clean = cell.trim().trim_matches('`').trim();
    let digits = clean
        .strip_prefix('v')
        .or_else(|| clean.strip_prefix('V'))
        .unwrap_or(clean)
        .trim();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u32>().ok()
}

/// 只读解析通用 Markdown 表格 `## 变更记录`（如 `| 版本 | 日期 | 变更说明 |`）
fn parse_changelog_table_history(content: &str) -> Vec<(u32, String)> {
    let mut in_code_fence = false;
    let mut in_section = false;
    let mut col_indices: Option<(usize, Option<usize>, usize)> = None;
    let mut history: Vec<(u32, String)> = Vec::new();

    for raw_line in content.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_code_fence = !in_code_fence;
            continue;
        }
        if in_code_fence {
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("## ") {
            let heading = rest.trim();
            if heading == "变更记录" || heading == "版本与变更记录" {
                in_section = true;
                col_indices = None;
                continue;
            } else if in_section {
                break;
            }
        } else if in_section && trimmed.starts_with("# ") {
            break;
        }

        if !in_section {
            continue;
        }

        let Some(cells) = parse_markdown_table_cells(trimmed) else {
            continue;
        };
        if is_markdown_table_separator(&cells) {
            continue;
        }

        if let Some((ver_idx, date_idx, desc_idx)) = col_indices {
            let Some(ver) = cells.get(ver_idx).and_then(|c| parse_table_version_number(c)) else {
                continue;
            };
            let date = date_idx
                .and_then(|i| cells.get(i))
                .map(|s| s.trim())
                .unwrap_or("");
            let desc = cells
                .get(desc_idx)
                .map(|s| s.trim())
                .unwrap_or("");
            let entry_text = match (desc.is_empty(), date.is_empty()) {
                (false, false) => format!("{desc}（{date}）"),
                (false, true) => desc.to_string(),
                (true, false) => date.to_string(),
                (true, true) => String::new(),
            };
            if !history.iter().any(|(v, _)| *v == ver) {
                history.push((ver, entry_text));
            }
        } else {
            let mut ver_idx = None;
            let mut date_idx = None;
            let mut desc_idx = None;
            for (idx, h) in cells.iter().enumerate() {
                let lower = h.to_ascii_lowercase();
                if ver_idx.is_none() && (h.contains("版本") || lower.contains("version")) {
                    ver_idx = Some(idx);
                } else if date_idx.is_none()
                    && (h.contains("日期") || h.contains("时间") || lower.contains("date"))
                {
                    date_idx = Some(idx);
                } else if desc_idx.is_none()
                    && (h.contains("说明")
                        || h.contains("摘要")
                        || h.contains("描述")
                        || h.contains("变更")
                        || lower.contains("summary")
                        || lower.contains("note")
                        || lower.contains("desc"))
                {
                    desc_idx = Some(idx);
                }
            }
            let v_i = ver_idx.unwrap_or(0);
            let d_i = desc_idx.unwrap_or_else(|| {
                (0..cells.len())
                    .rev()
                    .find(|&i| i != v_i && Some(i) != date_idx)
                    .unwrap_or(cells.len() - 1)
            });
            // 若首行本身就是数据行（极少数无表头场景），也兼容直接解析；否则记录表头映射
            if let Some(ver) = cells.get(v_i).and_then(|c| parse_table_version_number(c)) {
                let default_date = if cells.len() >= 3 { Some(1usize) } else { None };
                let default_desc = cells.len() - 1;
                let date = default_date
                    .and_then(|i| cells.get(i))
                    .map(|s| s.trim())
                    .unwrap_or("");
                let desc = cells.get(default_desc).map(|s| s.trim()).unwrap_or("");
                let entry_text = match (desc.is_empty(), date.is_empty()) {
                    (false, false) => format!("{desc}（{date}）"),
                    (false, true) => desc.to_string(),
                    (true, false) => date.to_string(),
                    (true, true) => String::new(),
                };
                col_indices = Some((0, default_date, default_desc));
                history.push((ver, entry_text));
            } else {
                col_indices = Some((v_i, date_idx, d_i));
            }
        }
    }

    history
}

/// 只读解析 `proposal.md` 版本信息（兼容存量顶部注释头与通用 `## 变更记录` Markdown 表格，严禁写回）
pub fn parse_proposal_version_header(content: &str) -> ProposalVersionInfo {
    let table_history = parse_changelog_table_history(content);
    let mut lines = content.lines().peekable();
    while let Some(line) = lines.peek() {
        if line.trim().is_empty() {
            lines.next();
        } else {
            break;
        }
    }
    let legacy_version = lines.next().and_then(parse_proposal_version_comment);
    let Some(mut version) = legacy_version else {
        let inferred_ver = table_history.iter().map(|(v, _)| *v).max().unwrap_or(1);
        return ProposalVersionInfo {
            version: inferred_ver,
            has_header: false,
            history: table_history,
        };
    };

    while let Some(line) = lines.peek() {
        if line.trim().is_empty() {
            lines.next();
        } else {
            break;
        }
    }

    let mut history = Vec::new();
    if lines.peek().is_some_and(|l| l.trim() == "## 版本与变更记录") {
        lines.next();
        for line in lines {
            if !is_version_block_metadata_line(line) {
                break;
            }
            if let Some(item) = parse_version_history_item(line) {
                history.push(item);
            }
        }
    }
    for (ver, desc) in table_history {
        if !history.iter().any(|(v, _)| *v == ver) {
            history.push((ver, desc));
        }
    }
    if let Some(max_hist_ver) = history.iter().map(|(v, _)| *v).max() {
        version = version.max(max_hist_ver);
    }

    ProposalVersionInfo {
        version,
        has_header: true,
        history,
    }
}

fn strip_proposal_version_header(content: &str) -> &str {
    let mut offset = 0usize;
    let mut saw_comment = false;
    let mut in_history_block = false;
    let mut after_comment_past_blank = false;
    let mut body_start = None;

    for raw_line in content.split_inclusive('\n') {
        let trimmed = raw_line.trim();
        if !saw_comment {
            if trimmed.is_empty() {
                offset += raw_line.len();
                continue;
            }
            if parse_proposal_version_comment(trimmed).is_some() {
                saw_comment = true;
                offset += raw_line.len();
                continue;
            }
            body_start = Some(offset);
            break;
        }

        if !in_history_block {
            if !after_comment_past_blank && trimmed.is_empty() {
                offset += raw_line.len();
                continue;
            }
            after_comment_past_blank = true;
            if trimmed == "## 版本与变更记录" {
                in_history_block = true;
                offset += raw_line.len();
                continue;
            }
            body_start = Some(offset);
            break;
        }

        if is_version_block_metadata_line(trimmed) {
            offset += raw_line.len();
            continue;
        }
        body_start = Some(offset);
        break;
    }

    let start = body_start.unwrap_or(if saw_comment { content.len() } else { 0 });
    content[start..].trim_start_matches(['\r', '\n'])
}

/// 幂等插入或更新 `proposal.md` 顶部版本头与 `## 版本与变更记录`，完整保留正文
///
/// TODO(wave1-cleanup): 待 `arbiter-app` 移除旧写盘调用后废弃移除
pub fn upsert_proposal_version_header(
    content: &str,
    next_version: u32,
    summary: &str,
    date_str: &str,
) -> String {
    let info = parse_proposal_version_header(content);
    let mut history = info.history;
    let clean_summary = summary.trim();
    let clean_date = date_str.trim();
    let entry_text = if clean_date.is_empty() {
        clean_summary.to_string()
    } else {
        format!("{clean_summary}（{clean_date}）")
    };
    if let Some(existing) = history.iter_mut().find(|(v, _)| *v == next_version) {
        existing.1 = entry_text;
    } else {
        history.push((next_version, entry_text));
    }

    let body = if info.has_header {
        strip_proposal_version_header(content)
    } else {
        content.trim_start_matches(['\r', '\n'])
    };

    let mut out = String::new();
    let _ = writeln!(out, "<!-- arbiter:proposal-version: v{next_version} -->");
    out.push_str("## 版本与变更记录\n");
    let _ = writeln!(out, "- **当前版本**: `v{next_version}`");
    out.push_str("- **变更简述**:\n");
    for (ver, desc) in &history {
        let _ = writeln!(out, "  - `v{ver}`: {desc}");
    }
    if !body.is_empty() {
        out.push('\n');
        out.push_str(body);
    }
    out
}

/// 计算文本内容的 SHA-256 小写十六进制摘要
pub fn compute_sha256_hex(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

/// `proposal.md` 行级 Diff 结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalLineDiff {
    pub unified: String,
    pub added: usize,
    pub removed: usize,
}

/// 基于 `similar` 计算两份 `proposal.md` 文本的行级增删数与 Unified Diff
pub fn compute_proposal_line_diff(old: &str, new: &str) -> ProposalLineDiff {
    let diff = TextDiff::from_lines(old, new);
    let mut added = 0usize;
    let mut removed = 0usize;
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    let unified = diff
        .unified_diff()
        .context_radius(3)
        .header("baseline/proposal.md", "current/proposal.md")
        .to_string();
    ProposalLineDiff {
        unified,
        added,
        removed,
    }
}

/// Git 规范仓远端 `proposal.md` 只读探测结果
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitRemoteProbeResult {
    pub is_git_repo: bool,
    pub has_upstream: bool,
    pub behind_count: usize,
    pub dirty_worktree: bool,
    pub local_commit: Option<String>,
    pub remote_commits: Vec<String>,
    pub error: Option<String>,
    pub default_branch_ref: Option<String>,
    pub default_branch_commit: Option<String>,
    pub default_branch_behind_count: usize,
    pub default_branch_commits: Vec<String>,
    pub default_branch_proposal_diff: String,
}

fn run_git_spec_cmd(spec_root: &Path, args: &[&str]) -> std::io::Result<std::process::Output> {
    Command::new("git")
        .arg("-C")
        .arg(spec_root)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
}

fn spec_repo_fetch_throttle() -> &'static Mutex<HashMap<PathBuf, Instant>> {
    static FETCH_TIMES: OnceLock<Mutex<HashMap<PathBuf, Instant>>> = OnceLock::new();
    FETCH_TIMES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn resolve_repo_relative_proposal_path(spec_root: &Path, slug: &str) -> (String, String) {
    let proposal_rel = format!("openspec/changes/{slug}/proposal.md");
    let prefix = run_git_spec_cmd(spec_root, &["rev-parse", "--show-prefix"])
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let repo_rel = if prefix.is_empty() {
        proposal_rel.clone()
    } else {
        format!("{prefix}{proposal_rel}")
    };
    (proposal_rel, repo_rel)
}

fn resolve_default_branch_ref(spec_root: &Path) -> Option<String> {
    if let Ok(out) = run_git_spec_cmd(
        spec_root,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    ) && out.status.success()
    {
        let sym = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !sym.is_empty()
            && run_git_spec_cmd(
                spec_root,
                &["rev-parse", "--verify", "--quiet", &format!("{sym}^{{commit}}")],
            )
            .ok()
            .is_some_and(|o| o.status.success())
        {
            return Some(sym);
        }
    }
    for candidate in ["origin/main", "origin/master"] {
        if run_git_spec_cmd(
            spec_root,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/remotes/{candidate}^{{commit}}"),
            ],
        )
        .ok()
        .is_some_and(|o| o.status.success())
        {
            return Some(candidate.to_string());
        }
    }
    None
}

fn git_show_text(spec_root: &Path, git_ref: &str, repo_rel: &str) -> Option<String> {
    let out = run_git_spec_cmd(spec_root, &["show", &format!("{git_ref}:{repo_rel}")]).ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn probe_range_proposal_commits(
    spec_root: &Path,
    range: &str,
    proposal_rel: &str,
    error: &mut Option<String>,
) -> (usize, Vec<String>) {
    let count = match run_git_spec_cmd(
        spec_root,
        &["rev-list", "--count", range, "--", proposal_rel],
    ) {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse::<usize>()
            .unwrap_or(0),
        Ok(out) => {
            if error.is_none() {
                let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
                if !msg.is_empty() {
                    *error = Some(msg);
                }
            }
            0
        }
        Err(e) => {
            if error.is_none() {
                *error = Some(format!("统计远端提交失败: {e}"));
            }
            0
        }
    };

    let commits = if count > 0 {
        run_git_spec_cmd(
            spec_root,
            &["log", "--oneline", "-n", "10", range, "--", proposal_rel],
        )
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
    } else {
        Vec::new()
    };

    (count, commits)
}

/// 只读探测 OpenSpec Git 规范仓远端是否有新的 `proposal.md` 提交（非 Git 目录自动降级）
pub fn probe_spec_repo_remote_proposal(
    spec_root: &Path,
    slug: &str,
    force_fetch: bool,
) -> GitRemoteProbeResult {
    if !spec_root.is_dir() {
        return GitRemoteProbeResult::default();
    }
    let Ok(inside_out) = run_git_spec_cmd(spec_root, &["rev-parse", "--is-inside-work-tree"])
    else {
        return GitRemoteProbeResult::default();
    };
    if !inside_out.status.success()
        || String::from_utf8_lossy(&inside_out.stdout).trim() != "true"
    {
        return GitRemoteProbeResult::default();
    }

    let local_commit = run_git_spec_cmd(spec_root, &["rev-parse", "--short", "HEAD"])
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());

    let dirty_worktree = run_git_spec_cmd(spec_root, &["status", "--porcelain"])
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| !String::from_utf8_lossy(&o.stdout).trim().is_empty());

    let upstream_ref = run_git_spec_cmd(
        spec_root,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    )
    .ok()
    .filter(|o| o.status.success())
    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    .filter(|s| !s.is_empty());
    let has_upstream = upstream_ref.is_some();

    let has_origin = run_git_spec_cmd(spec_root, &["remote", "get-url", "origin"])
        .ok()
        .is_some_and(|o| o.status.success());

    if !has_upstream && !has_origin {
        return GitRemoteProbeResult {
            is_git_repo: true,
            dirty_worktree,
            local_commit,
            ..Default::default()
        };
    }

    let mut error: Option<String> = None;
    let cache_key = fs::canonicalize(spec_root).unwrap_or_else(|_| spec_root.to_path_buf());
    let should_fetch = {
        let mut guard = spec_repo_fetch_throttle()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let due = force_fetch
            || guard
                .get(&cache_key)
                .is_none_or(|prev| now.duration_since(*prev) >= Duration::from_secs(30));
        if due {
            guard.insert(cache_key, now);
        }
        due
    };
    if should_fetch {
        let fetch_args: &[&str] = if has_upstream {
            &["fetch", "--quiet"]
        } else {
            &["fetch", "origin", "--quiet"]
        };
        match run_git_spec_cmd(spec_root, fetch_args) {
            Ok(out) if !out.status.success() => {
                let err_txt = String::from_utf8_lossy(&out.stderr).trim().to_string();
                error = Some(if !err_txt.is_empty() {
                    err_txt
                } else {
                    "git fetch 失败".to_string()
                });
            }
            Err(e) => {
                error = Some(format!("执行 git fetch 失败: {e}"));
            }
            Ok(_) => {}
        }
    }

    let (proposal_rel, repo_rel) = resolve_repo_relative_proposal_path(spec_root, slug);
    let (behind_count, remote_commits) = if has_upstream {
        probe_range_proposal_commits(spec_root, "HEAD..@{u}", &proposal_rel, &mut error)
    } else {
        (0, Vec::new())
    };

    let mut default_branch_ref = None;
    let mut default_branch_commit = None;
    let mut default_branch_behind_count = 0usize;
    let mut default_branch_commits = Vec::new();
    let mut default_branch_proposal_diff = String::new();

    if let Some(def_ref) = resolve_default_branch_ref(spec_root)
        && upstream_ref.as_deref() != Some(def_ref.as_str())
        && let Some(def_commit) = run_git_spec_cmd(
            spec_root, &["rev-parse", "--verify", "--quiet", &format!("{def_ref}^{{commit}}")],
        )
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|commit| !commit.is_empty())
    {
        let range = format!("HEAD..{def_commit}");
        let (def_count, def_commits) =
            probe_range_proposal_commits(spec_root, &range, &proposal_rel, &mut error);
        let remote_text = git_show_text(spec_root, &def_commit, &repo_rel);
        if remote_text.is_some() || def_count > 0 {
            let local_text = fs::read_to_string(spec_root.join(&proposal_rel))
                .ok()
                .or_else(|| git_show_text(spec_root, "HEAD", &repo_rel))
                .unwrap_or_default();
            let remote_is_none = remote_text.is_none();
            let remote_body = remote_text.unwrap_or_default();
            let diff_unified = if local_text == remote_body {
                String::new()
            } else {
                TextDiff::from_lines(&local_text, &remote_body)
                    .unified_diff()
                    .context_radius(3)
                    .header("local/proposal.md", &format!("{def_ref}/proposal.md"))
                    .to_string()
            };
            if !diff_unified.is_empty() || (remote_is_none && def_count > 0) {
                default_branch_ref = Some(def_ref);
                default_branch_commit = Some(def_commit);
                default_branch_behind_count = def_count;
                default_branch_commits = def_commits;
                default_branch_proposal_diff = diff_unified;
            }
        }
    }

    GitRemoteProbeResult {
        is_git_repo: true,
        has_upstream,
        behind_count,
        dirty_worktree,
        local_commit,
        remote_commits,
        error,
        default_branch_ref,
        default_branch_commit,
        default_branch_behind_count,
        default_branch_commits,
        default_branch_proposal_diff,
    }
}

/// 从指定 Git 引用（如 `@{u}` / `origin/main` / 提交哈希）只读提取 `proposal.md` 原始正文（不改动本地工作区，不裁剪空白内容，由调用方判定空目标）
pub fn read_git_ref_proposal_content(
    spec_root: &Path,
    git_ref: &str,
    slug: &str,
) -> Result<String> {
    let clean_ref = git_ref.trim();
    if clean_ref.is_empty()
        || clean_ref.starts_with('-')
        || clean_ref.contains(':')
        || clean_ref.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        bail!("非法的 Git 引用名称: {git_ref:?}");
    }
    let clean_slug = slug.trim();
    if clean_slug.is_empty()
        || clean_slug == "."
        || clean_slug.contains("..")
        || clean_slug.contains('/')
        || clean_slug.contains('\\')
    {
        bail!("非法的 OpenSpec Change 标识: {slug:?}");
    }

    let (proposal_rel, repo_rel) = resolve_repo_relative_proposal_path(spec_root, clean_slug);
    let show_spec = format!("{clean_ref}:{repo_rel}");
    let show_out = run_git_spec_cmd(spec_root, &["show", &show_spec])
        .with_context(|| format!("读取 {show_spec} 失败"))?;
    if !show_out.status.success() {
        let stderr = String::from_utf8_lossy(&show_out.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            format!("exit status {}", show_out.status)
        } else {
            stderr
        };
        bail!("从 {clean_ref} 读取 {proposal_rel} 失败: {detail}");
    }
    String::from_utf8(show_out.stdout)
        .with_context(|| format!("{show_spec} 不是有效的 UTF-8 文本"))
}

/// 在工作树干净时从指定 Git 引用（如 `origin/main`）安全检出单个 `proposal.md` 覆盖本地文件
pub fn sync_proposal_from_git_ref(spec_root: &Path, slug: &str, git_ref: &str) -> Result<String> {
    let clean_slug = slug.trim();
    if clean_slug.is_empty()
        || clean_slug == "."
        || clean_slug.contains("..")
        || clean_slug.contains('/')
        || clean_slug.contains('\\')
    {
        bail!("非法的 OpenSpec Change 标识: {slug:?}");
    }
    let clean_ref = git_ref.trim();
    if clean_ref.is_empty()
        || clean_ref.starts_with('-')
        || clean_ref.contains(':')
        || clean_ref.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        bail!("非法的 Git 引用名称: {git_ref:?}");
    }

    let status_out =
        run_git_spec_cmd(spec_root, &["status", "--porcelain"]).context("检查 Git 工作区状态失败")?;
    if !status_out.status.success() {
        let stderr = String::from_utf8_lossy(&status_out.stderr).trim().to_string();
        bail!("检查 Git 工作区状态失败: {stderr}");
    }
    if !String::from_utf8_lossy(&status_out.stdout)
        .trim()
        .is_empty()
    {
        bail!("本地规范仓库存在未提交改动，已禁止从 {clean_ref} 覆盖 proposal.md");
    }

    let ref_check = run_git_spec_cmd(
        spec_root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{clean_ref}^{{commit}}"),
        ],
    )
    .context("校验 Git 引用失败")?;
    if !ref_check.status.success() {
        bail!("未找到有效的 Git 引用: {clean_ref}");
    }

    let (proposal_rel, repo_rel) = resolve_repo_relative_proposal_path(spec_root, clean_slug);
    let commit = String::from_utf8_lossy(&ref_check.stdout);
    let show_spec = format!("{}:{repo_rel}", commit.trim());
    let show_out = run_git_spec_cmd(spec_root, &["show", &show_spec])
        .with_context(|| format!("读取 {show_spec} 失败"))?;
    if !show_out.status.success() {
        let stderr = String::from_utf8_lossy(&show_out.stderr).trim().to_string();
        bail!("从 {clean_ref} 读取 {proposal_rel} 失败: {stderr}");
    }
    let content = String::from_utf8(show_out.stdout)
        .with_context(|| format!("{show_spec} 不是有效的 UTF-8 文本"))?;

    let target_path = spec_root.join(&proposal_rel);
    if let Some(parent) = target_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("创建变更目录失败: {}", parent.display()))?;
    }
    fs::write(&target_path, &content)
        .with_context(|| format!("写入本地 proposal.md 失败: {}", target_path.display()))?;
    Ok(content)
}

/// 在工作树干净时安全执行 `git pull --ff-only`，存在未提交改动时直接拒绝
pub fn safe_ff_pull_spec_repo(spec_root: &Path) -> Result<String> {
    let status_out =
        run_git_spec_cmd(spec_root, &["status", "--porcelain"]).context("检查 Git 工作区状态失败")?;
    if !status_out.status.success() {
        let stderr = String::from_utf8_lossy(&status_out.stderr).trim().to_string();
        bail!("检查 Git 工作区状态失败: {stderr}");
    }
    if !String::from_utf8_lossy(&status_out.stdout)
        .trim()
        .is_empty()
    {
        bail!("本地规范仓库存在未提交改动，已禁止自动 pull 覆盖");
    }

    let pull_out =
        run_git_spec_cmd(spec_root, &["pull", "--ff-only"]).context("执行 git pull --ff-only 失败")?;
    if !pull_out.status.success() {
        let stderr = String::from_utf8_lossy(&pull_out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&pull_out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        bail!("git pull --ff-only 失败: {detail}");
    }
    Ok(String::from_utf8_lossy(&pull_out.stdout).trim().to_string())
}

fn normalize_path_for_compare(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    let mut suffix = Vec::new();
    let mut cur = path;
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            suffix.push(name.to_os_string());
        }
        if let Ok(canon_parent) = fs::canonicalize(parent) {
            let mut out = canon_parent;
            for part in suffix.into_iter().rev() {
                out.push(part);
            }
            return out;
        }
        cur = parent;
    }
    path.to_path_buf()
}

/// 将选定规范路径下最新 `proposal.md` 按需同步复制到各目标业务仓变更目录（同路径自动跳过）
pub fn sync_proposal_to_target_repos(
    spec_root: &Path,
    slug: &str,
    target_repos: &[(String, PathBuf)],
    change_id: Option<&str>,
) -> Result<Vec<PathBuf>> {
    let src_dir = spec_root.join("openspec").join("changes").join(slug);
    let src_file = src_dir.join("proposal.md");
    if !src_file.is_file() {
        bail!("未找到源需求文档: {}", src_file.display());
    }
    let content = fs::read_to_string(&src_file)
        .with_context(|| format!("读取源需求文档失败: {}", src_file.display()))?;
    let src_canon = fs::canonicalize(&src_dir).unwrap_or(src_dir);

    let mut written = Vec::new();
    let mut seen_dirs = HashSet::new();
    for (_repo_name, repo_path) in target_repos {
        let dst_dir = resolve_subrepo_change_dir(repo_path, slug, change_id);
        let dst_canon = normalize_path_for_compare(&dst_dir);
        if dst_canon == src_canon || !seen_dirs.insert(dst_canon) {
            continue;
        }
        fs::create_dir_all(&dst_dir)
            .with_context(|| format!("创建目标变更目录失败: {}", dst_dir.display()))?;
        let dst_file = dst_dir.join("proposal.md");
        fs::write(&dst_file, &content)
            .with_context(|| format!("写入目标需求文档失败: {}", dst_file.display()))?;
        written.push(dst_file);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_key_and_crud_roundtrip() {
        let dir = std::env::temp_dir().join(format!("arbiter-os-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let tasks_path = dir.join("tasks.md");

        let t1 = append_openspec_task(&tasks_path, "1. 后端", "1.1 实现登录接口").unwrap();
        assert_eq!(t1.task_key, "1.1");
        let t2 = append_openspec_task(&tasks_path, "1. 后端", "1.2 添加单测").unwrap();
        assert_eq!(t2.task_key, "1.2");
        let t3 = append_openspec_task(&tasks_path, "2. 前端", "完善错误提示").unwrap();
        assert!(!t3.task_key.is_empty());

        set_openspec_task_done_by_key(&tasks_path, "1.1", "", true).unwrap();
        edit_openspec_task_by_key(&tasks_path, "1.2", "", "1.2 添加登录与边界单测").unwrap();
        delete_openspec_task_by_key(&tasks_path, &t3.task_key, "完善错误提示").unwrap();

        let parsed = parse_tasks_markdown(&tasks_path);
        assert_eq!(parsed.len(), 2);
        assert!(parsed[0].done);
        assert_eq!(parsed[1].text, "1.2 添加登录与边界单测");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn slug_and_fingerprint_work() {
        assert_eq!(suggest_change_slug("Fix Pay Timeout!"), "fix-pay-timeout");
        let zh_slug = suggest_change_slug("给外呼任务加超时重试");
        assert!(!zh_slug.is_empty());
        assert!(
            zh_slug
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        );
        assert!(!zh_slug.starts_with('-') && !zh_slug.ends_with('-'));
        assert!(zh_slug.contains("timeout") || zh_slug.contains("retry"));

        let dir = std::env::temp_dir().join(format!("arbiter-fp-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let chg = create_openspec_change_ex(&dir, "quick-fix", true).unwrap();
        assert_eq!(chg, "quick-fix");
        assert!(has_skip_specs_flag(&dir.join("openspec/changes/quick-fix")));
        let fp1 = compute_change_dir_fingerprint(&dir, "quick-fix");
        fs::write(
            dir.join("openspec/changes/quick-fix/proposal.md"),
            "# Why\n",
        )
        .unwrap();
        let fp2 = compute_change_dir_fingerprint(&dir, "quick-fix");
        assert_ne!(fp1, fp2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_pending_hub_changes_detects_unmerged_branch_changes() {
        let dir = std::env::temp_dir().join(format!("arbiter-unmerged-hub-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let git = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(args)
                .output()
                .expect("run git");
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "-b", "master"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        fs::write(dir.join("README.md"), "init\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "init"]);

        git(&["checkout", "-b", "feat-from-pm"]);
        fs::create_dir_all(dir.join("openspec/changes/pm-draft-req")).unwrap();
        fs::write(
            dir.join("openspec/changes/pm-draft-req/proposal.md"),
            "| 字段 | 内容 |\n|---|---|\n\n## Why\n\n支持跨分支自动识别未合入需求\n",
        )
        .unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "add pm draft"]);
        git(&["checkout", "master"]);

        let pending = scan_pending_hub_changes_ex(
            &[("cs-openspec".to_string(), dir.clone())],
            &HashSet::new(),
            false,
        );
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].slug, "pm-draft-req");
        assert_eq!(pending[0].source_branch.as_deref(), Some("feat-from-pm"));
        assert_eq!(pending[0].summary_hint, "支持跨分支自动识别未合入需求");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_subrepo_change_dir_prefers_exact_change_id_match() {
        let dir = std::env::temp_dir().join(format!("arbiter-subrepo-cid-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let dir_1001 = dir.join("openspec/changes/pay-retry-1001");
        let dir_1002 = dir.join("openspec/changes/pay-retry-1002");
        fs::create_dir_all(&dir_1001).unwrap();
        fs::create_dir_all(&dir_1002).unwrap();

        let matched = find_subrepo_change_dir(&dir, "pay-retry", Some("1002")).unwrap();
        assert_eq!(matched, dir_1002);

        let matched_1001 = find_subrepo_change_dir(&dir, "pay-retry", Some("1001")).unwrap();
        assert_eq!(matched_1001, dir_1001);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn workspace_archive_plan_orders_subrepos_before_hub_and_aborts_on_failure() {
        let base = std::env::temp_dir().join(format!("arbiter-arch-plan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let hub_path = base.join("hub");
        let sub1_path = base.join("sub1");
        let sub2_path = base.join("sub2");
        fs::create_dir_all(hub_path.join("openspec/changes/feat-x")).unwrap();
        fs::create_dir_all(sub1_path.join("openspec/changes/feat-x-101/specs")).unwrap();
        fs::create_dir_all(sub2_path.join("openspec/changes/feat-x-101/specs")).unwrap();

        // 故意将总仓放在入参首位，验证编排强制先子仓后总仓，且总仓无 specs/ 自动传 skip_specs = true
        let targets = vec![
            RepoArchiveTarget {
                repo_name: "spec-hub".to_string(),
                repo_path: hub_path.clone(),
                change_dir_name: "feat-x".to_string(),
                is_spec_hub: true,
                skip_specs: false,
            },
            RepoArchiveTarget {
                repo_name: "sub1".to_string(),
                repo_path: sub1_path.clone(),
                change_dir_name: "feat-x-101".to_string(),
                is_spec_hub: false,
                skip_specs: false,
            },
            RepoArchiveTarget {
                repo_name: "sub2".to_string(),
                repo_path: sub2_path.clone(),
                change_dir_name: "feat-x-101".to_string(),
                is_spec_hub: false,
                skip_specs: false,
            },
        ];

        let mut seen: Vec<(String, bool)> = Vec::new();
        let report_ok = archive_openspec_workspace_plan_with(&targets, |t, skip| {
            seen.push((t.repo_name.clone(), skip));
            Ok(format!("archived {}", t.repo_name))
        });
        assert!(report_ok.all_ok);
        assert_eq!(
            seen,
            vec![
                ("sub1".to_string(), false),
                ("sub2".to_string(), false),
                ("spec-hub".to_string(), true),
            ]
        );
        assert_eq!(report_ok.results.len(), 3);

        // 子仓 sub1 失败时立即中断，跳过 sub2 与 spec-hub
        let mut seen_fail: Vec<String> = Vec::new();
        let report_fail = archive_openspec_workspace_plan_with(&targets, |t, _skip| {
            seen_fail.push(t.repo_name.clone());
            if t.repo_name == "sub1" {
                bail!("归档失败: sub1 validation error");
            }
            Ok("ok".to_string())
        });
        assert!(!report_fail.all_ok);
        assert_eq!(seen_fail, vec!["sub1".to_string()]);
        assert_eq!(report_fail.results.len(), 1);
        assert!(!report_fail.results[0].ok);
        assert_eq!(report_fail.results[0].message, "归档失败: sub1 validation error");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn fingerprint_multi_detects_subrepo_changes() {
        let base = std::env::temp_dir().join(format!("arbiter-fp-multi-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let hub = base.join("hub");
        let sub_dir = base.join("sub/openspec/changes/feat-y-200");
        fs::create_dir_all(hub.join("openspec/changes/feat-y")).unwrap();
        fs::create_dir_all(sub_dir.join("specs/core")).unwrap();
        fs::write(hub.join("openspec/changes/feat-y/proposal.md"), "# Why\n").unwrap();
        fs::write(sub_dir.join("design.md"), "# Design v1\n").unwrap();
        fs::write(sub_dir.join("test-plan.md"), "# Test v1\n").unwrap();
        fs::write(sub_dir.join("specs/core/spec.md"), "# Spec v1\n").unwrap();

        let extra = vec![sub_dir.clone()];
        let fp1 = compute_change_dir_fingerprint_multi(&hub, "feat-y", &extra);
        assert_ne!(fp1, 0);

        fs::write(sub_dir.join("design.md"), "# Design v2 updated\n").unwrap();
        let fp2 = compute_change_dir_fingerprint_multi(&hub, "feat-y", &extra);
        assert_ne!(fp1, fp2);

        fs::write(sub_dir.join("specs/core/spec.md"), "# Spec v2 updated\n").unwrap();
        let fp3 = compute_change_dir_fingerprint_multi(&hub, "feat-y", &extra);
        assert_ne!(fp2, fp3);

        fs::write(sub_dir.join("test-plan.md"), "# Test v2 updated\n").unwrap();
        let fp4 = compute_change_dir_fingerprint_multi(&hub, "feat-y", &extra);
        assert_ne!(fp3, fp4);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn proposal_version_header_parse_and_upsert_idempotent() {
        let legacy = "# Proposal\n\n## Why\nLegacy requirement body.\n";
        let legacy_info = parse_proposal_version_header(legacy);
        assert_eq!(
            legacy_info,
            ProposalVersionInfo {
                version: 1,
                has_header: false,
                history: Vec::new(),
            }
        );

        let v1_doc = upsert_proposal_version_header(legacy, 1, "初始需求定型", "2026-12-03");
        let v1_info = parse_proposal_version_header(&v1_doc);
        assert_eq!(
            v1_info,
            ProposalVersionInfo {
                version: 1,
                has_header: true,
                history: vec![(1, "初始需求定型（2026-12-03）".to_string())],
            }
        );
        assert!(v1_doc.ends_with(legacy));

        // 幂等重复写入不产生重复头或重复历史
        let v1_idempotent =
            upsert_proposal_version_header(&v1_doc, 1, "初始需求定型", "2026-12-03");
        assert_eq!(v1_idempotent, v1_doc);

        // 前导空行 + 递增版本保留历史与完整正文
        let with_leading_blank = format!("\n\n  \n{v1_doc}");
        let v2_doc =
            upsert_proposal_version_header(&with_leading_blank, 2, "补充两段式变更", "2026-12-04");
        let v2_info = parse_proposal_version_header(&v2_doc);
        assert_eq!(
            v2_info,
            ProposalVersionInfo {
                version: 2,
                has_header: true,
                history: vec![
                    (1, "初始需求定型（2026-12-03）".to_string()),
                    (2, "补充两段式变更（2026-12-04）".to_string()),
                ],
            }
        );
        assert!(v2_doc.contains("## Why\nLegacy requirement body.\n"));
        assert!(!v2_doc.contains("<!-- arbiter:proposal-version: v1 -->"));
    }

    #[test]
    fn sha256_and_proposal_line_diff_work() {
        let h1 = compute_sha256_hex("hello\n");
        let h2 = compute_sha256_hex("hello\n");
        let h3 = compute_sha256_hex("hello world\n");
        assert_eq!(h1.len(), 64);
        assert_eq!(h1, h2);
        assert_ne!(h1, h3);

        let old = "line1\nline2\nline3\n";
        let new = "line1\nline2-updated\nline3\nline4\n";
        let diff = compute_proposal_line_diff(old, new);
        assert_eq!(diff.removed, 1);
        assert_eq!(diff.added, 2);
        assert!(diff.unified.contains("--- baseline/proposal.md"));
        assert!(diff.unified.contains("+++ current/proposal.md"));
        assert!(diff.unified.contains("-line2"));
        assert!(diff.unified.contains("+line2-updated"));
        assert!(diff.unified.contains("+line4"));
    }

    #[test]
    fn sync_proposal_to_target_repos_skips_same_path_and_copies_others() {
        let base = std::env::temp_dir().join(format!("arbiter-sync-prop-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let hub = base.join("hub");
        let sub_a = base.join("sub-a");
        let sub_b = base.join("sub-b");
        fs::create_dir_all(hub.join("openspec/changes/demo-feat")).unwrap();
        fs::create_dir_all(&sub_a).unwrap();
        fs::create_dir_all(&sub_b).unwrap();

        let prop_content = upsert_proposal_version_header("# Why\nSync test\n", 1, "init", "2026-12-03");
        fs::write(
            hub.join("openspec/changes/demo-feat/proposal.md"),
            &prop_content,
        )
        .unwrap();

        let targets = vec![
            ("hub".to_string(), hub.clone()),
            ("sub-a".to_string(), sub_a.clone()),
            ("sub-b".to_string(), sub_b.clone()),
        ];
        let written = sync_proposal_to_target_repos(&hub, "demo-feat", &targets, Some("1001")).unwrap();
        assert_eq!(written.len(), 2);
        assert!(written.iter().any(|p| p.starts_with(&sub_a)));
        assert!(written.iter().any(|p| p.starts_with(&sub_b)));
        let copied_a = fs::read_to_string(
            sub_a.join("openspec/changes/demo-feat-1001/proposal.md"),
        )
        .unwrap();
        assert_eq!(copied_a, prop_content);

        let sub_c = base.join("sub-c");
        fs::create_dir_all(&sub_c).unwrap();
        let same_only = vec![("hub".to_string(), hub.clone()), ("sub-c".to_string(), sub_c.clone())];
        let written_no_cid =
            sync_proposal_to_target_repos(&hub, "demo-feat", &same_only, None).unwrap();
        assert_eq!(written_no_cid.len(), 1);
        assert_eq!(
            written_no_cid[0],
            sub_c.join("openspec/changes/demo-feat/proposal.md")
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn fingerprint_detects_optional_constraint_sql_and_config_files() {
        let base = std::env::temp_dir().join(format!("arbiter-fp-opt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let hub = base.join("hub");
        let change_dir = hub.join("openspec/changes/opt-watch");
        fs::create_dir_all(&change_dir).unwrap();
        fs::write(change_dir.join("proposal.md"), "# Why\n").unwrap();

        let fp0 = compute_change_dir_fingerprint_multi(&hub, "opt-watch", &[]);
        for (idx, fname) in [
            "design-constraints.md",
            "changes.sql",
            "config-changes.properties",
            "config-changes.yaml",
        ]
        .iter()
        .enumerate()
        {
            fs::write(change_dir.join(fname), format!("v{idx}\n")).unwrap();
            let fp_next = compute_change_dir_fingerprint_multi(&hub, "opt-watch", &[]);
            assert_ne!(fp0, fp_next, "expected fingerprint change for {fname}");
            // 进一步修改内容验证 mtime/size 变化也可触发
            fs::write(change_dir.join(fname), format!("v{idx}-modified-content\n")).unwrap();
            let fp_mod = compute_change_dir_fingerprint_multi(&hub, "opt-watch", &[]);
            assert_ne!(fp_next, fp_mod, "expected fingerprint update on edit for {fname}");
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn stage_dispatch_and_new_prompts_omit_user_text_from_short_msg() {
        let base = std::env::temp_dir().join(format!("arbiter-dispatch-msg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let hub = base.join("hub");
        let sub = base.join("sub");
        let prompt_dir = base.join("prompts");
        fs::create_dir_all(hub.join("openspec/changes/concise-test")).unwrap();
        fs::create_dir_all(&sub).unwrap();

        let secret_brief = "机密用户输入描述XYZ_SHOULD_NOT_APPEAR_IN_SHORT_MSG";
        let (p1, msg1) = prepare_openspec_stage_dispatch_ex(
            &hub,
            "concise-test",
            "proposal",
            &prompt_dir,
            Some(secret_brief),
            &[],
            None,
        )
        .unwrap();
        assert!(!msg1.contains(secret_brief));
        assert!(msg1.contains(&p1.display().to_string()));
        assert!(fs::read_to_string(&p1).unwrap().contains(secret_brief));

        let (p2, msg2) = prepare_openspec_stage_dispatch_ex(
            &hub,
            "concise-test",
            "design",
            &prompt_dir,
            Some(secret_brief),
            &[("sub".to_string(), sub.clone())],
            None,
        )
        .unwrap();
        assert!(!msg2.contains(secret_brief));
        assert!(msg2.contains(&p2.display().to_string()));
        assert!(fs::read_to_string(&p2).unwrap().contains(secret_brief));

        let (pf, msg_f) = prepare_openspec_proposal_finalize_dispatch(
            Some(&prompt_dir),
            "concise-test",
            "讨论上下文秘密片段",
            &hub,
            1,
            "初始需求定型",
            "2026-12-03",
        )
        .unwrap();
        assert_eq!(pf, prompt_dir.join("finalize-proposal-concise-test.md"));
        assert!(!msg_f.contains("讨论上下文秘密片段"));
        assert!(msg_f.contains(&pf.display().to_string()));
        let pf_body = fs::read_to_string(&pf).unwrap();
        assert!(!pf_body.contains("<!-- arbiter:proposal-version:"));
        assert!(!pf_body.contains("## 版本与变更记录"));
        assert!(pf_body.contains("## 变更记录"));
        assert!(pf_body.contains("## 验收标准"));
        assert!(pf_body.contains("严禁生成或修改 `design.md`"));

        let (pe, msg_e) = prepare_openspec_amend_explore_dispatch(
            Some(&prompt_dir),
            "concise-test",
            2,
            "新增只读探索原因ABC",
            "# Proposal body",
            "M src/lib.rs",
            "1.1 [x] done",
            Some("+extra diff"),
        )
        .unwrap();
        assert_eq!(pe, prompt_dir.join("amend-explore-concise-test-rev2.md"));
        let expected_summary =
            amend_explore_summary_file_path(&prompt_dir, "concise-test", 2);
        assert_eq!(
            expected_summary,
            prompt_dir.join("amend-explore-concise-test-rev2-summary.md")
        );
        assert!(!msg_e.contains("新增只读探索原因ABC"));
        assert!(msg_e.contains(&pe.display().to_string()));
        assert!(msg_e.contains(&expected_summary.display().to_string()));
        let pe_body = fs::read_to_string(&pe).unwrap();
        assert!(pe_body.contains("新增只读探索原因ABC"));
        assert!(pe_body.contains(&expected_summary.display().to_string()));
        assert!(pe_body.contains("严禁修改业务代码"));

        let ws_a_prompts = base.join("workspaces/ws-a/prompts");
        let ws_b_prompts = base.join("workspaces/ws-b/prompts");
        let (pa, msg_a) = prepare_openspec_amend_explore_dispatch_with_prompt_dir(
            Some(&ws_a_prompts),
            Some(&hub),
            "concise-test",
            3,
            "工作区 A 探索原因",
            "# Proposal A",
            "",
            "",
            None,
        )
        .unwrap();
        let (pb_exp, msg_b_exp) = prepare_openspec_amend_explore_dispatch_with_prompt_dir(
            Some(&ws_b_prompts),
            Some(&hub),
            "concise-test",
            3,
            "工作区 B 探索原因",
            "# Proposal B",
            "",
            "",
            None,
        )
        .unwrap();
        assert_eq!(pa, ws_a_prompts.join("amend-explore-concise-test-rev3.md"));
        assert_eq!(pb_exp, ws_b_prompts.join("amend-explore-concise-test-rev3.md"));
        assert_ne!(pa, pb_exp);
        let sum_a = amend_explore_summary_file_path(&ws_a_prompts, "concise-test", 3);
        let sum_b = amend_explore_summary_file_path(&ws_b_prompts, "concise-test", 3);
        assert!(msg_a.contains(&sum_a.display().to_string()));
        assert!(msg_b_exp.contains(&sum_b.display().to_string()));
        let pa_body = fs::read_to_string(&pa).unwrap();
        let pb_exp_body = fs::read_to_string(&pb_exp).unwrap();
        assert!(pa_body.contains(&hub.display().to_string()));
        assert!(pa_body.contains("工作区 A 探索原因"));
        assert!(!pa_body.contains(&ws_b_prompts.display().to_string()));
        assert!(pb_exp_body.contains("工作区 B 探索原因"));
        assert!(!pb_exp_body.contains(&ws_a_prompts.display().to_string()));

        let (fa, _) = prepare_openspec_proposal_finalize_dispatch(
            Some(&ws_a_prompts),
            "concise-test",
            "A 拍板结论",
            &hub,
            2,
            "A 修订",
            "2026-12-05",
        )
        .unwrap();
        let (fb, _) = prepare_openspec_proposal_finalize_dispatch(
            Some(&ws_b_prompts),
            "concise-test",
            "B 拍板结论",
            &hub,
            2,
            "B 修订",
            "2026-12-05",
        )
        .unwrap();
        assert_eq!(fa, ws_a_prompts.join("finalize-proposal-concise-test.md"));
        assert_eq!(fb, ws_b_prompts.join("finalize-proposal-concise-test.md"));
        assert!(fs::read_to_string(&fa).unwrap().contains("A 拍板结论"));
        assert!(fs::read_to_string(&fb).unwrap().contains("B 拍板结论"));

        let (pb, msg_b) = prepare_openspec_plan_bundle_dispatch(
            &hub,
            "concise-test",
            &prompt_dir,
            Some(secret_brief),
            &[("sub".to_string(), sub.clone())],
            &[],
            Some("sub"),
            Some("42"),
        )
        .unwrap();
        assert!(!msg_b.contains(secret_brief));
        assert!(msg_b.contains(&pb.display().to_string()));
        assert!(msg_b.contains("arbiter-ctl spec sync-design"));
        assert!(fs::read_to_string(&pb).unwrap().contains("arbiter-ctl spec sync-design"));

        let (pi, msg_i) = prepare_openspec_incremental_recompute_dispatch(
            Some(&prompt_dir),
            "concise-test",
            1,
            2,
            "-old\n+new",
            "M src/main.rs",
            "1.1 [x] kept\n1.2 [x] impacted",
            &[("sub".to_string(), sub)],
            Some("sub"),
            Some("42"),
        )
        .unwrap();
        assert_eq!(
            pi,
            prompt_dir.join("incremental-recompute-concise-test-v2.md")
        );
        assert!(!msg_i.contains("-old\n+new"));
        assert!(msg_i.contains(&pi.display().to_string()));
        let pi_body = fs::read_to_string(&pi).unwrap();
        assert!(pi_body.contains("arbiter-ctl spec reopen"));
        assert!(pi_body.contains("arbiter-ctl spec validate"));
        assert!(pi_body.contains("arbiter-ctl spec sync-design"));
        assert!(msg_i.contains("arbiter-ctl spec sync-design"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn remote_probe_degrades_for_non_git_and_safe_pull_rejects_dirty_worktree() {
        let base = std::env::temp_dir().join(format!("arbiter-git-probe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let non_git = base.join("plain-dir");
        fs::create_dir_all(&non_git).unwrap();

        let degraded = probe_spec_repo_remote_proposal(&non_git, "demo", false);
        assert!(!degraded.is_git_repo);
        assert!(!degraded.has_upstream);
        assert_eq!(degraded.behind_count, 0);
        assert!(!degraded.dirty_worktree);
        assert!(degraded.error.is_none());

        // 初始化本地裸仓 + 克隆仓，验证远端新提交探测与脏工作树拒绝自动 pull
        let remote = base.join("remote.git");
        let writer = base.join("writer");
        let local = base.join("local");
        let run_git = |cwd: Option<&Path>, args: &[&str]| {
            let mut cmd = Command::new("git");
            if let Some(d) = cwd {
                cmd.arg("-C").arg(d);
            }
            let out = cmd
                .args(args)
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .expect("run git");
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };

        run_git(None, &["init", "--bare", remote.to_str().unwrap()]);
        run_git(None, &["clone", remote.to_str().unwrap(), writer.to_str().unwrap()]);
        run_git(Some(&writer), &["config", "user.email", "test@example.com"]);
        run_git(Some(&writer), &["config", "user.name", "Test"]);
        fs::create_dir_all(writer.join("openspec/changes/ext-sync")).unwrap();
        fs::write(
            writer.join("openspec/changes/ext-sync/proposal.md"),
            "# Why\nv1\n",
        )
        .unwrap();
        run_git(Some(&writer), &["add", "."]);
        run_git(Some(&writer), &["commit", "-m", "init proposal"]);
        run_git(Some(&writer), &["push", "origin", "HEAD"]);

        run_git(None, &["clone", remote.to_str().unwrap(), local.to_str().unwrap()]);
        run_git(Some(&local), &["config", "user.email", "test@example.com"]);
        run_git(Some(&local), &["config", "user.name", "Test"]);

        // 远端推送新提交
        fs::write(
            writer.join("openspec/changes/ext-sync/proposal.md"),
            "# Why\nv2 from pm\n",
        )
        .unwrap();
        run_git(Some(&writer), &["add", "."]);
        run_git(Some(&writer), &["commit", "-m", "pm update proposal"]);
        run_git(Some(&writer), &["push", "origin", "HEAD"]);

        let probe_behind = probe_spec_repo_remote_proposal(&local, "ext-sync", true);
        assert!(probe_behind.is_git_repo);
        assert!(probe_behind.has_upstream);
        assert_eq!(probe_behind.behind_count, 1);
        assert!(!probe_behind.dirty_worktree);
        assert!(probe_behind.local_commit.is_some());
        assert_eq!(probe_behind.remote_commits.len(), 1);
        assert!(probe_behind.remote_commits[0].contains("pm update proposal"));

        // 制造未提交本地改动 -> safe_ff_pull_spec_repo 必须拒绝覆盖
        fs::write(local.join("untracked.txt"), "dirty\n").unwrap();
        let dirty_probe = probe_spec_repo_remote_proposal(&local, "ext-sync", false);
        assert!(dirty_probe.dirty_worktree);
        let err = safe_ff_pull_spec_repo(&local).unwrap_err();
        assert!(err.to_string().contains("禁止自动 pull 覆盖"));

        // 清理脏文件后安全 ff-only pull 成功
        fs::remove_file(local.join("untracked.txt")).unwrap();
        safe_ff_pull_spec_repo(&local).unwrap();
        let pulled = fs::read_to_string(local.join("openspec/changes/ext-sync/proposal.md")).unwrap();
        assert!(pulled.contains("v2 from pm"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn remote_probe_detects_default_branch_without_upstream_and_sync_from_git_ref_guards_dirty() {
        let base =
            std::env::temp_dir().join(format!("arbiter-git-default-probe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let remote = base.join("remote.git");
        let writer = base.join("writer");
        let local = base.join("local");
        let run_git = |cwd: Option<&Path>, args: &[&str]| {
            let mut cmd = Command::new("git");
            if let Some(d) = cwd {
                cmd.arg("-C").arg(d);
            }
            let out = cmd
                .args(args)
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .expect("run git");
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };

        run_git(None, &["init", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
        run_git(None, &["clone", remote.to_str().unwrap(), writer.to_str().unwrap()]);
        run_git(Some(&writer), &["config", "user.email", "test@example.com"]);
        run_git(Some(&writer), &["config", "user.name", "Test"]);
        run_git(Some(&writer), &["checkout", "-B", "main"]);
        fs::create_dir_all(writer.join("openspec/changes/def-sync")).unwrap();
        fs::write(
            writer.join("openspec/changes/def-sync/proposal.md"),
            "# Why\nv1\n",
        )
        .unwrap();
        run_git(Some(&writer), &["add", "."]);
        run_git(Some(&writer), &["commit", "-m", "init main proposal"]);
        run_git(Some(&writer), &["push", "-u", "origin", "main"]);

        run_git(None, &["clone", remote.to_str().unwrap(), local.to_str().unwrap()]);
        run_git(Some(&local), &["config", "user.email", "test@example.com"]);
        run_git(Some(&local), &["config", "user.name", "Test"]);
        // 切到无 @{u} 的本地特性分支
        run_git(Some(&local), &["checkout", "-b", "feat/no-upstream"]);

        // 远端 main 新增提交更新 proposal.md
        fs::write(
            writer.join("openspec/changes/def-sync/proposal.md"),
            "# Why\nv2 from origin main\n",
        )
        .unwrap();
        run_git(Some(&writer), &["add", "."]);
        run_git(Some(&writer), &["commit", "-m", "pm update on main"]);
        run_git(Some(&writer), &["push", "origin", "main"]);

        let probe = probe_spec_repo_remote_proposal(&local, "def-sync", true);
        assert!(probe.is_git_repo);
        assert!(!probe.has_upstream);
        assert_eq!(probe.behind_count, 0);
        assert_eq!(probe.default_branch_ref.as_deref(), Some("origin/main"));
        assert_eq!(probe.default_branch_behind_count, 1);
        assert_eq!(probe.default_branch_commits.len(), 1);
        assert!(probe.default_branch_commits[0].contains("pm update on main"));
        assert!(probe.default_branch_proposal_diff.contains("-v1"));
        assert!(probe.default_branch_proposal_diff.contains("+v2 from origin main"));

        // 脏工作树必须拒绝单文件同步
        fs::write(local.join("dirty.txt"), "local wip\n").unwrap();
        let dirty_err = sync_proposal_from_git_ref(&local, "def-sync", "origin/main").unwrap_err();
        assert!(dirty_err.to_string().contains("未提交改动"));

        // 非法 slug / ref 注入拒绝
        fs::remove_file(local.join("dirty.txt")).unwrap();
        assert!(sync_proposal_from_git_ref(&local, ".", "origin/main").is_err());
        assert!(sync_proposal_from_git_ref(&local, "def-sync", "--upload-pack=evil").is_err());

        // 干净工作树同步成功，仅更新 proposal.md
        let synced = sync_proposal_from_git_ref(&local, "def-sync", "origin/main").unwrap();
        assert!(synced.contains("v2 from origin main"));
        let disk = fs::read_to_string(local.join("openspec/changes/def-sync/proposal.md")).unwrap();
        assert_eq!(disk, synced);

        // 本地工作树已与 origin/main 一致时，不再继续误报默认分支漂移
        let post_sync_probe = probe_spec_repo_remote_proposal(&local, "def-sync", false);
        assert!(post_sync_probe.default_branch_ref.is_none());
        assert_eq!(post_sync_probe.default_branch_behind_count, 0);
        assert!(post_sync_probe.default_branch_commits.is_empty());
        assert!(post_sync_probe.default_branch_proposal_diff.is_empty());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn chinese_proposal_title_and_change_summary_title_work() {
        assert_eq!(
            extract_chinese_proposal_title("# **工作空间文件操作与发现体验优化**\n\n## Why\n细节", "ws-ux"),
            "工作空间文件操作与发现体验优化"
        );
        assert_eq!(
            extract_chinese_proposal_title(
                "---\ntitle: ignored\n---\n<!-- comment -->\n## Why\n> - 1. [ ] 支持 `config-changes.*` [点击查看](https://example.com) 同步",
                "ws-ux"
            ),
            "支持 config-changes.* 点击查看 同步"
        );
        assert_eq!(
            extract_chinese_proposal_title("  \n# \n- \n> \n", "fallback-slug"),
            "需求提案：fallback-slug"
        );
        let long_input = "这是一个非常长的中文需求标题用于验证截断逻辑是否能够保持单行输出并且在六十个字符处优雅截断不再继续向下换行并且继续追加更多测试字符以确保超过六十个字符上限";
        let truncated = extract_chinese_proposal_title(long_input, "long");
        assert!(!truncated.contains('\n'));
        assert!(truncated.ends_with('…'));
        assert_eq!(truncated.chars().count(), 61);

        let base = std::env::temp_dir().join(format!("arbiter-summary-title-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let c1 = base.join("openspec/changes/alpha-ux");
        let c2 = base.join("openspec/changes/beta-empty");
        fs::create_dir_all(&c1).unwrap();
        fs::create_dir_all(&c2).unwrap();
        fs::write(c1.join("proposal.md"), "# 看板导航与交互流优化\n\n## Why\n背景\n").unwrap();

        assert_eq!(
            extract_proposal_title_from_file(&c1.join("proposal.md")).as_deref(),
            Some("看板导航与交互流优化")
        );
        assert_eq!(extract_proposal_title_from_file(&c2.join("proposal.md")), None);

        let summaries = list_openspec_change_summaries(&base);
        let s1 = summaries.iter().find(|s| s.name == "alpha-ux").unwrap();
        let s2 = summaries.iter().find(|s| s.name == "beta-empty").unwrap();
        assert_eq!(s1.title.as_deref(), Some("看板导航与交互流优化"));
        assert_eq!(s2.title, None);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn parallel_apply_dispatch_ex_handles_reviewer_modes() {
        let base = std::env::temp_dir().join(format!("arbiter-parallel-apply-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let hub = base.join("openspec");
        let repo_a = base.join("repo-a");
        let prompt_dir = base.join("prompts");
        fs::create_dir_all(hub.join("openspec/changes/demo-par")).unwrap();
        fs::create_dir_all(&repo_a).unwrap();

        let tasks = vec![
            ParallelApplyTask {
                key: "1.1".to_string(),
                group: "1. 核心实现".to_string(),
                title: "完成模块 A".to_string(),
                repo_name: Some("repo-a".to_string()),
                depends_on: Vec::new(),
                ready: true,
            },
            ParallelApplyTask {
                key: "2.1".to_string(),
                group: "2. 联调".to_string(),
                title: "完成联调 B".to_string(),
                repo_name: Some("repo-a".to_string()),
                depends_on: vec!["1.1".to_string()],
                ready: false,
            },
        ];

        // 默认 compat 与 has_external_reviewer == false 一致
        let (p_no_rev, msg_no_rev) = prepare_openspec_parallel_apply_dispatch(
            &hub,
            "demo-par",
            &prompt_dir,
            &[("repo-a".to_string(), repo_a.clone())],
            Some("repo-a"),
            None,
            &tasks,
        )
        .unwrap();
        let body_no_rev = fs::read_to_string(&p_no_rev).unwrap();
        // 开关双态统一：不再有编码内自审提示词
        assert!(!body_no_rev.contains("主 Agent 单点顺序勾选"));
        assert!(!body_no_rev.contains("不再调用 `arbiter-ctl spec submit`"));
        assert!(body_no_rev.contains("arbiter-ctl spec claim <task-key>"));
        assert!(body_no_rev.contains("arbiter-ctl spec submit <task-key>"));
        assert!(msg_no_rev.contains("arbiter-ctl spec submit <task-key>"));

        // has_external_reviewer == true
        let (p_ext_rev, msg_ext_rev) = prepare_openspec_parallel_apply_dispatch_ex(
            &hub,
            "demo-par",
            &prompt_dir,
            &[("repo-a".to_string(), repo_a)],
            Some("repo-a"),
            None,
            &tasks,
            true,
        )
        .unwrap();
        let body_ext_rev = fs::read_to_string(&p_ext_rev).unwrap();
        assert!(!body_ext_rev.contains("主 Agent 单点顺序勾选"));
        assert!(body_ext_rev.contains("严禁预先手改"));
        assert!(body_ext_rev.contains("arbiter-ctl spec claim <task-key>"));
        assert!(body_ext_rev.contains("arbiter-ctl spec submit <task-key>"));
        assert!(body_ext_rev.contains("arbiter-ctl spec approve"));
        assert!(!body_ext_rev.contains("不再调用 `arbiter-ctl spec submit`"));
        assert!(msg_ext_rev.contains("arbiter-ctl spec submit <task-key>"));
        assert!(msg_ext_rev.contains("严禁预先手改 `[x]`"));
        assert!(msg_ext_rev.contains("外部 Reviewer"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn incremental_recompute_and_stage_dispatches_include_guards_and_chinese_constraints() {
        let base = std::env::temp_dir().join(format!("arbiter-zh-guards-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let hub = base.join("openspec");
        let sub = base.join("sub");
        let prompt_dir = base.join("prompts");
        fs::create_dir_all(hub.join("openspec/changes/zh-check")).unwrap();
        fs::create_dir_all(&sub).unwrap();

        let (p_stage, _) = prepare_openspec_stage_dispatch_ex(
            &hub,
            "zh-check",
            "design",
            &prompt_dir,
            None,
            &[("sub".to_string(), sub.clone())],
            None,
        )
        .unwrap();
        let (p_bundle, _) = prepare_openspec_plan_bundle_dispatch(
            &hub,
            "zh-check",
            &prompt_dir,
            None,
            &[("sub".to_string(), sub.clone())],
            &[],
            Some("sub"),
            None,
        )
        .unwrap();
        let (p_final, _) = prepare_openspec_proposal_finalize_dispatch(
            Some(&prompt_dir),
            "zh-check",
            "# 工作空间体验优化\n详情",
            &hub,
            1,
            "定型",
            "2026-12-04",
        )
        .unwrap();
        let (p_inc, _) = prepare_openspec_incremental_recompute_dispatch(
            Some(&prompt_dir),
            "zh-check",
            1,
            2,
            "-a\n+b",
            "",
            "1.1 [x] ok",
            &[("sub".to_string(), sub)],
            Some("sub"),
            None,
        )
        .unwrap();

        for path in [&p_stage, &p_bundle, &p_final, &p_inc] {
            let body = fs::read_to_string(path).unwrap();
            assert!(body.contains("## Why"), "missing ## Why in {}", path.display());
            assert!(body.contains("## What Changes"), "missing ## What Changes in {}", path.display());
            assert!(body.contains("### Requirement:"), "missing ### Requirement: in {}", path.display());
            assert!(body.contains("#### Scenario:"), "missing #### Scenario: in {}", path.display());
            assert!(body.contains("`WHEN`"), "missing WHEN in {}", path.display());
            assert!(body.contains("`THEN`"), "missing THEN in {}", path.display());
            assert!(body.contains("强制使用中文"), "missing 强制使用中文 in {}", path.display());
        }

        let final_body = fs::read_to_string(&p_final).unwrap();
        assert!(final_body.contains("# 工作空间体验优化"));

        let inc_body = fs::read_to_string(&p_inc).unwrap();
        assert!(inc_body.contains("arbiter-ctl spec add"));
        assert!(inc_body.contains("二次读取磁盘最新 `tasks.md`"));
        assert!(!inc_body.contains("仅在文件末尾追加"));
        assert!(inc_body.contains("--group"));
        assert!(inc_body.contains("终态"));
        assert!(inc_body.contains("严禁基于旧快照整文件覆写"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn load_openspec_workspace_populates_multi_repo_artifact_file_metas() {
        let base = std::env::temp_dir().join(format!("arbiter-file-metas-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let hub = base.join("openspec");
        let repo_a = base.join("repo-a");
        let repo_nested = repo_a.join("nested-sub");

        let hub_chg = hub.join("openspec/changes/multi-meta");
        let a_chg = repo_a.join("openspec/changes/multi-meta-99");
        let nested_chg = repo_nested.join("openspec/changes/multi-meta-99");

        fs::create_dir_all(&hub_chg).unwrap();
        fs::create_dir_all(a_chg.join("specs/board-navigation-and-flow")).unwrap();
        fs::create_dir_all(nested_chg.join("specs/nested-cap")).unwrap();

        fs::write(hub_chg.join("proposal.md"), "# 多仓元数据提案\n").unwrap();
        fs::write(a_chg.join("overall-design.md"), "# 全局方案\n").unwrap();
        fs::write(a_chg.join("design-constraints.md"), "# 跨仓约束\n").unwrap();
        fs::write(a_chg.join("design.md"), "# A 仓方案\n").unwrap();
        fs::write(
            a_chg.join("specs/board-navigation-and-flow/spec.md"),
            "## Purpose\n导航规范\n",
        )
        .unwrap();
        fs::write(a_chg.join("tasks.md"), "- [ ] 1.1 任务 A\n").unwrap();
        fs::write(a_chg.join("test-plan.md"), "# A 仓自测\n").unwrap();
        fs::write(a_chg.join("changes.sql"), "SELECT 1;\n").unwrap();
        fs::write(a_chg.join("config-changes.properties"), "k=v\n").unwrap();

        fs::write(nested_chg.join("design.md"), "# Nested 方案\n").unwrap();
        fs::write(
            nested_chg.join("specs/nested-cap/spec.md"),
            "## Purpose\n子仓规范\n",
        )
        .unwrap();
        fs::write(nested_chg.join("tasks.md"), "- [x] 2.1 任务 Nested\n").unwrap();

        let snap = load_openspec_workspace_with_change_id(
            &base,
            &[repo_a.clone(), repo_nested.clone()],
            &base,
            Some(&hub),
            Some(&repo_a),
            true,
            Some(&hub),
            Some("multi-meta"),
            "multi-meta",
            Some("99"),
        );

        let meta_for = |id: &str| -> &Vec<OpenSpecArtifactFileMeta> {
            &snap
                .artifacts
                .iter()
                .find(|a| a.id == id)
                .unwrap_or_else(|| panic!("missing artifact {id}"))
                .file_metas
        };

        let prop_metas = meta_for("proposal");
        assert_eq!(prop_metas.len(), 1);
        assert_eq!(prop_metas[0].repo_name.as_deref(), Some("openspec"));
        assert_eq!(prop_metas[0].rel_path, "proposal.md");

        let overall_metas = meta_for("overall-design");
        assert_eq!(overall_metas.len(), 1);
        assert_eq!(overall_metas[0].repo_name.as_deref(), Some("repo-a"));
        assert_eq!(overall_metas[0].rel_path, "overall-design.md");

        let design_metas = meta_for("design");
        assert_eq!(design_metas.len(), 2);
        assert!(design_metas.iter().any(|m| {
            m.repo_name.as_deref() == Some("repo-a") && m.rel_path == "design.md"
        }));
        // 最长前缀匹配确保 nested-sub 不会被外层 repo-a 误吞
        assert!(design_metas.iter().any(|m| {
            m.repo_name.as_deref() == Some("nested-sub") && m.rel_path == "design.md"
        }));

        let specs_metas = meta_for("specs");
        assert!(specs_metas.iter().any(|m| {
            m.repo_name.as_deref() == Some("repo-a")
                && m.rel_path == "specs/board-navigation-and-flow/spec.md"
        }));
        assert!(specs_metas.iter().any(|m| {
            m.repo_name.as_deref() == Some("nested-sub")
                && m.rel_path == "specs/nested-cap/spec.md"
        }));

        let tasks_metas = meta_for("tasks");
        assert_eq!(tasks_metas.len(), 2);
        assert!(tasks_metas.iter().any(|m| {
            m.repo_name.as_deref() == Some("repo-a") && m.rel_path == "tasks.md"
        }));
        assert!(tasks_metas.iter().any(|m| {
            m.repo_name.as_deref() == Some("nested-sub") && m.rel_path == "tasks.md"
        }));

        assert_eq!(meta_for("test-plan")[0].repo_name.as_deref(), Some("repo-a"));
        assert_eq!(meta_for("test-plan")[0].rel_path, "test-plan.md");
        assert_eq!(
            meta_for("design-constraints")[0].repo_name.as_deref(),
            Some("repo-a")
        );
        assert_eq!(meta_for("design-constraints")[0].rel_path, "design-constraints.md");
        assert_eq!(meta_for("changes-sql")[0].repo_name.as_deref(), Some("repo-a"));
        assert_eq!(meta_for("changes-sql")[0].rel_path, "changes.sql");
        assert_eq!(
            meta_for("config-changes")[0].repo_name.as_deref(),
            Some("repo-a")
        );
        assert_eq!(
            meta_for("config-changes")[0].rel_path,
            "config-changes.properties"
        );

        // 单仓无外部 SpecHub 且无 mounted_repos 时，repo_name 为 None 且 rel_path 保持简洁
        let single = base.join("single-repo");
        fs::create_dir_all(single.join("openspec/changes/solo")).unwrap();
        fs::write(single.join("openspec/changes/solo/proposal.md"), "# 单仓提案\n").unwrap();
        let single_snap = load_openspec_workspace_ex(
            &single,
            &[],
            &single,
            None,
            false,
            Some(&single),
            Some("solo"),
            "solo",
        );
        let solo_prop = single_snap
            .artifacts
            .iter()
            .find(|a| a.id == "proposal")
            .unwrap();
        assert_eq!(solo_prop.file_metas.len(), 1);
        assert_eq!(solo_prop.file_metas[0].repo_name, None);
        assert_eq!(solo_prop.file_metas[0].rel_path, "proposal.md");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn parse_proposal_version_header_supports_markdown_changelog_table_readonly() {
        let md = "\
# 异步多语言 LSP 升级

## Why
提升并发稳定性。

## 变更记录

| 版本 | 日期 | 变更说明 |
| --- | --- | --- |
| v1 | 2026-12-03 | 初始需求定型 |
| `v2` | 2026-12-04 | 补充两段式探索与拍板 |
";
        let info = parse_proposal_version_header(md);
        assert!(!info.has_header);
        assert_eq!(info.version, 2);
        assert_eq!(
            info.history,
            vec![
                (1, "初始需求定型（2026-12-03）".to_string()),
                (2, "补充两段式探索与拍板（2026-12-04）".to_string()),
            ]
        );

        // 2 列表格 & 代码块内的假标题不干扰
        let two_col = "\
# 简单提案

```markdown
## 变更记录
| 版本 | 变更说明 |
| v99 | 代码块内示例 |
```

## 变更记录

| 版本 | 变更说明 |
| --- | --- |
| v1 | 首版 |
| V3 | 跳过 v2 直接发布 v3 |
";
        let info2 = parse_proposal_version_header(two_col);
        assert!(!info2.has_header);
        assert_eq!(info2.version, 3);
        assert_eq!(
            info2.history,
            vec![(1, "首版".to_string()), (3, "跳过 v2 直接发布 v3".to_string())]
        );
    }

    #[test]
    fn repo_openspec_context_untruncated_and_priority_declared_across_dispatches() {
        let base = std::env::temp_dir().join(format!("arbiter-ctx-full-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let hub = base.join("hub");
        let sub = base.join("sub");
        let prompt_dir = base.join("prompts");
        fs::create_dir_all(hub.join("openspec/changes/ctx-full")).unwrap();
        fs::create_dir_all(hub.join("docs")).unwrap();
        fs::create_dir_all(sub.join("openspec")).unwrap();
        fs::create_dir_all(sub.join("docs")).unwrap();

        let padding = "x".repeat(1500);
        let hub_cfg = format!(
            "schema: spec-driven\ncontext: |\n  {padding}\nrules:\n  design:\n    - HUB_TAIL_RULE_AFTER_1500\n"
        );
        let sub_cfg = format!(
            "schema: spec-driven\ncontext: |\n  {padding}\nrules:\n  tasks:\n    - SUB_TAIL_RULE_AFTER_1500\n"
        );
        fs::write(hub.join("openspec/config.yaml"), &hub_cfg).unwrap();
        fs::write(hub.join("docs/architecture.md"), "# 架构\nHUB_ARCH_MARKER\n").unwrap();
        fs::write(sub.join("openspec/config.yaml"), &sub_cfg).unwrap();
        fs::write(sub.join("docs/architecture.md"), "# 子仓架构\nSUB_ARCH_MARKER\n").unwrap();

        let (pf, _) = prepare_openspec_proposal_finalize_dispatch(
            Some(&prompt_dir),
            "ctx-full",
            "讨论上下文",
            &hub,
            1,
            "定型",
            "2026-12-05",
        )
        .unwrap();
        let (ps, _) = prepare_openspec_stage_dispatch_ex(
            &hub,
            "ctx-full",
            "design",
            &prompt_dir,
            None,
            &[("sub".to_string(), sub.clone())],
            None,
        )
        .unwrap();
        let (pb, _) = prepare_openspec_plan_bundle_dispatch(
            &hub,
            "ctx-full",
            &prompt_dir,
            None,
            &[("sub".to_string(), sub.clone())],
            &[],
            Some("sub"),
            None,
        )
        .unwrap();
        let (pi, _) = prepare_openspec_incremental_recompute_dispatch(
            Some(&hub),
            "ctx-full",
            1,
            2,
            "-old\n+new",
            "",
            "1.1 [x] done",
            &[("sub".to_string(), sub.clone())],
            Some("sub"),
            None,
        )
        .unwrap();

        for p in [&ps, &pb, &pi] {
            let body = fs::read_to_string(p).unwrap();
            assert!(
                body.contains("HUB_TAIL_RULE_AFTER_1500"),
                "truncated hub config.yaml in {}",
                p.display()
            );
            assert!(
                body.contains("SUB_TAIL_RULE_AFTER_1500"),
                "missing sub config.yaml in {}",
                p.display()
            );
            assert!(body.contains("HUB_ARCH_MARKER"));
            assert!(body.contains("SUB_ARCH_MARKER"));
            assert!(body.contains("优先级高于 Arbiter 内置通用默认模板"));
        }

        let pf_body = fs::read_to_string(&pf).unwrap();
        assert!(pf_body.contains("HUB_TAIL_RULE_AFTER_1500"));
        assert!(pf_body.contains("HUB_ARCH_MARKER"));
        assert!(pf_body.contains("优先级高于 Arbiter 内置通用默认模板"));

        // fetch_openspec_instructions 回退路径（不存在的 change 触发回退读取 config.yaml）也不截断 1200 字
        let fallback_inst =
            fetch_openspec_instructions(&hub, "nonexistent-fallback-change", "apply");
        assert!(fallback_inst.contains("HUB_TAIL_RULE_AFTER_1500"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn skeletons_mermaid_in_place_recompute_tasks_binding_and_init_rules() {
        let base = std::env::temp_dir().join(format!("arbiter-skel-rules-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let hub = base.join("hub");
        let sub_a = base.join("sub-a");
        let sub_b = base.join("sub-b");
        let fresh_repo = base.join("fresh-init");
        let prompt_dir = base.join("prompts");
        fs::create_dir_all(hub.join("openspec/changes/skel-demo")).unwrap();
        fs::create_dir_all(&sub_a).unwrap();
        fs::create_dir_all(&sub_b).unwrap();
        fs::create_dir_all(&fresh_repo).unwrap();

        // init_openspec_repo 生成通用骨架与 Mermaid 规则且不含任何特定公司私规
        init_openspec_repo(&fresh_repo).unwrap();
        let init_cfg = fs::read_to_string(fresh_repo.join("openspec/config.yaml")).unwrap();
        assert!(init_cfg.contains("rules:"));
        assert!(init_cfg.contains("flowchart TD"));
        assert!(init_cfg.contains("sequenceDiagram"));
        assert!(init_cfg.contains("stateDiagram-v2"));
        assert!(init_cfg.contains("erDiagram"));
        assert!(init_cfg.contains("验收标准"));
        let lower_cfg = init_cfg.to_ascii_lowercase();
        for forbidden in ["ying", "apollo", "nacos", "tapd", "yapi", "xcollection"] {
            assert!(
                !lower_cfg.contains(forbidden),
                "init config.yaml should not contain {forbidden}"
            );
        }

        // 已有自定义 rules: 的 config.yaml 不会被 init_openspec_repo 覆盖
        let custom_repo = base.join("custom-init");
        fs::create_dir_all(custom_repo.join("openspec")).unwrap();
        let custom_cfg = "schema: spec-driven\nrules:\n  proposal:\n    - KEEP_MY_CUSTOM_RULE\n";
        fs::write(custom_repo.join("openspec/config.yaml"), custom_cfg).unwrap();
        init_openspec_repo(&custom_repo).unwrap();
        assert_eq!(
            fs::read_to_string(custom_repo.join("openspec/config.yaml")).unwrap(),
            custom_cfg
        );

        // 多仓 plan_bundle + design/tasks stage + 增量原地修订
        let (pb, _) = prepare_openspec_plan_bundle_dispatch(
            &hub,
            "skel-demo",
            &prompt_dir,
            None,
            &[
                ("sub-a".to_string(), sub_a.clone()),
                ("sub-b".to_string(), sub_b.clone()),
            ],
            &[],
            Some("sub-a"),
            None,
        )
        .unwrap();
        let pb_body = fs::read_to_string(&pb).unwrap();
        assert!(pb_body.contains("## 1. 背景与约束"));
        assert!(pb_body.contains("docs/architecture.md"));
        assert!(pb_body.contains("## 3. 核心流程与架构图"));
        assert!(pb_body.contains("flowchart TD"));
        assert!(pb_body.contains("sequenceDiagram"));
        assert!(pb_body.contains("stateDiagram-v2"));
        assert!(pb_body.contains("erDiagram"));
        assert!(pb_body.contains("## 5. 边界条件与风险降级"));
        assert!(pb_body.contains("## 6. 待确认问题"));
        assert!(pb_body.contains("关联 `design.md` 章节"));
        assert!(pb_body.contains("完成验证方式"));
        assert!(pb_body.contains("数据库 DDL 与跨仓接口契约必须独立作为第一组"));
        assert!(pb_body.contains("## 1. 系统边界与各子仓职责划分矩阵"));

        let (pt, _) = prepare_openspec_stage_dispatch_ex(
            &hub,
            "skel-demo",
            "tasks",
            &prompt_dir,
            None,
            &[("sub-a".to_string(), sub_a.clone())],
            None,
        )
        .unwrap();
        let pt_body = fs::read_to_string(&pt).unwrap();
        assert!(pt_body.contains("关联 `design.md` 章节"));
        assert!(pt_body.contains("完成验证方式"));

        let (pi, _) = prepare_openspec_incremental_recompute_dispatch(
            Some(&prompt_dir),
            "skel-demo",
            1,
            2,
            "-old\n+new",
            "",
            "1.1 [x] done",
            &[("sub-a".to_string(), sub_a)],
            Some("sub-a"),
            None,
        )
        .unwrap();
        let pi_body = fs::read_to_string(&pi).unwrap();
        assert!(pi_body.contains("原地修订"));
        assert!(pi_body.contains("严禁仅在文档末尾追加补丁段落"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn parallel_apply_dispatch_includes_opsx_apply_loop_stop_loss_rules() {
        let base = std::env::temp_dir().join(format!("arbiter-opsx-loop-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let hub = base.join("hub");
        let repo_a = base.join("repo-a");
        let prompt_dir = base.join("prompts");
        fs::create_dir_all(hub.join("openspec/changes/loop-demo")).unwrap();
        fs::create_dir_all(&repo_a).unwrap();

        let tasks = vec![ParallelApplyTask {
            key: "1.1".to_string(),
            group: "1. 核心实现".to_string(),
            title: "实现模块 A".to_string(),
            repo_name: Some("repo-a".to_string()),
            depends_on: Vec::new(),
            ready: true,
        }];

        for has_ext in [false, true] {
            let (p, msg) = prepare_openspec_parallel_apply_dispatch_ex(
                &hub,
                "loop-demo",
                &prompt_dir,
                &[("repo-a".to_string(), repo_a.clone())],
                Some("repo-a"),
                None,
                &tasks,
                has_ext,
            )
            .unwrap();
            let body = fs::read_to_string(&p).unwrap();
            assert!(body.contains("轻量节奏"));
            assert!(body.contains("标准节奏"));
            assert!(body.contains("文件/模块写边界"));
            assert!(body.contains("机器校验未通过不得进入"));
            assert!(body.contains("严禁 Fixer 自证关闭"));
            assert!(body.contains("独立只读 Reviewer Subagent 基于最新磁盘源码复核"));
            assert!(body.contains("最大轮次上限默认 5 轮"));
            assert!(body.contains("同一问题连续 2 次修复失败"));
            assert!(body.contains("交由人工介入决策"));
            assert!(msg.contains("严禁 Fixer 自证关闭"));
            assert!(msg.contains("连续 2 次失败"));
        }

        let _ = fs::remove_dir_all(&base);
    }

    fn make_candidate(name: &str, is_ref_repo: bool) -> CandidateRepoInfo {
        CandidateRepoInfo {
            name: name.to_string(),
            rel_path: PathBuf::from(format!("services/{name}")),
            abs_path: PathBuf::from(format!("/repo/{name}")),
            is_ref_repo,
        }
    }

    #[test]
    fn precheck_plan_repos_handles_zero_repos_non_goals_fences_ref_repos_and_word_boundaries() {
        let proposal = "\
# 提案
## Why
需要修改 `ui` 与 order-svc，并调用 auth 服务。
代码示例中出现的非目标标题不应触发跳过：
```markdown
## Non-Goals
```
之后需要继续调整 gateway-core 模块。

## non-goals
不修改 excluded-a 与 `db`。
### 细分子项
也不修改 excluded-b。
```markdown
## 误导标题
不修改 excluded-c。
```
继续在 non-goals 中忽略 excluded-d。

## 非目标
不改 non-goal-zh。

## 非目标范围
不改 non-goal-scope。

## What Changes
- 路径 `src/app/main.rs`、包名 `com.foo.api` 与词 `rapid` 不应误命中。
- 命名 `my-app` 与 `app_v2` 也不应误命中。
- 短名 ui 不带反引号不应命中。
- 参考仓 ref-repo 虽然被提及但应跳过。
";

        let candidates = vec![
            make_candidate("excluded-a", false),
            make_candidate("excluded-b", false),
            make_candidate("excluded-c", false),
            make_candidate("excluded-d", false),
            make_candidate("non-goal-zh", false),
            make_candidate("non-goal-scope", false),
            make_candidate("db", false),
            make_candidate("ui", false),
            make_candidate("gateway-core", false),
            make_candidate("order-svc", false),
            make_candidate("order-svc", false), // 测试按候选顺序保留命中去重
            make_candidate("app", false),
            make_candidate("api", false),
            make_candidate("ref-repo", true),
            make_candidate("auth", false),
        ];

        let res_zero = precheck_plan_repos(0, proposal, &candidates);
        assert!(res_zero.zero_business_repos);
        let hit_names: Vec<&str> = res_zero
            .mentioned_unmounted_repos
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(hit_names, vec!["ui", "gateway-core", "order-svc", "auth"]);

        let res_one = precheck_plan_repos(1, "仅改 ui 不带反引号", &[make_candidate("ui", false)]);
        assert!(!res_one.zero_business_repos);
        assert!(res_one.mentioned_unmounted_repos.is_empty());

        let res_short_backtick =
            precheck_plan_repos(2, "改动 `ui` 视图", &[make_candidate("ui", false)]);
        assert!(!res_short_backtick.zero_business_repos);
        assert_eq!(res_short_backtick.mentioned_unmounted_repos.len(), 1);
        assert_eq!(res_short_backtick.mentioned_unmounted_repos[0].name, "ui");
    }

    #[test]
    fn plan_bundle_with_scope_dual_mode_and_single_to_multi_relaxation() {
        let base = std::env::temp_dir().join(format!("arbiter-scope-bundle-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let hub = base.join("hub");
        let repo_a = base.join("repo-a");
        let prompt_dir = base.join("prompts");
        fs::create_dir_all(hub.join("openspec/changes/scope-demo")).unwrap();
        fs::create_dir_all(&repo_a).unwrap();

        let ctx_auto = RepoScopeDispatchContext {
            candidate_repos: vec![
                make_candidate("billing-svc", false),
                make_candidate("legacy-ref", true),
            ],
            auto_mount_missing_repos: true,
        };
        let (p_auto, msg_auto) = prepare_openspec_plan_bundle_dispatch_with_scope(
            &hub,
            "scope-demo",
            &prompt_dir,
            None,
            &[("repo-a".to_string(), repo_a.clone())],
            &[],
            Some("repo-a"),
            None,
            Some(&ctx_auto),
        )
        .unwrap();
        let body_auto = fs::read_to_string(&p_auto).unwrap();
        assert!(body_auto.contains("`billing-svc`"));
        assert!(body_auto.contains("`legacy-ref`"));
        assert!(!body_auto.contains("[当前为只读参考仓]"));
        assert!(body_auto.contains("arbiter-ctl repo add <repo>"));
        assert!(body_auto.contains("primary_repo"));
        assert!(body_auto.contains("is_multi_repo"));
        assert!(body_auto.contains("overall_design_path"));
        assert!(body_auto.contains("--kind auto-mounted"));
        assert!(!body_auto.contains("--kind reference"));
        assert!(body_auto.contains("--kind redundant"));
        assert!(body_auto.contains("严禁 AI 自动执行 `arbiter-ctl repo remove` 或传 `--force`"));
        assert!(!body_auto.contains("不要生成 `overall-design.md`（无需冗余全局方案文件）"));
        assert!(body_auto.contains("若经 `arbiter-ctl repo add` 自动补充后有效需改造业务仓数 `>= 2`"));
        assert!(!body_auto.contains("## 1. 系统边界与各子仓职责划分矩阵"));
        assert!(!msg_auto.contains("（单仓勿生成 `overall-design.md`）"));

        let ctx_manual = RepoScopeDispatchContext {
            candidate_repos: vec![make_candidate("billing-svc", false)],
            auto_mount_missing_repos: false,
        };
        let (p_manual, msg_manual) = prepare_openspec_plan_bundle_dispatch_with_scope(
            &hub,
            "scope-demo",
            &prompt_dir,
            None,
            &[("repo-a".to_string(), repo_a.clone())],
            &[],
            Some("repo-a"),
            None,
            Some(&ctx_manual),
        )
        .unwrap();
        let body_manual = fs::read_to_string(&p_manual).unwrap();
        assert!(body_manual.contains("--kind missing --pause"));
        assert!(body_manual.contains("严禁写入任何方案文件"));
        assert!(body_manual.contains("--kind redundant"));
        assert!(body_manual.contains("不要生成 `overall-design.md`（无需冗余全局方案文件）"));
        assert!(!body_manual.contains("## 1. 系统边界与各子仓职责划分矩阵"));
        assert!(msg_manual.contains("（单仓勿生成 `overall-design.md`）"));

        let ctx_empty = RepoScopeDispatchContext {
            candidate_repos: Vec::new(),
            auto_mount_missing_repos: true,
        };
        let (p_empty, _) = prepare_openspec_plan_bundle_dispatch_with_scope(
            &hub,
            "scope-demo",
            &prompt_dir,
            None,
            &[("repo-a".to_string(), repo_a)],
            &[],
            Some("repo-a"),
            None,
            Some(&ctx_empty),
        )
        .unwrap();
        let body_empty = fs::read_to_string(&p_empty).unwrap();
        assert!(body_empty.contains("当前无未挂载候选仓"));
        assert!(body_empty.contains("不要生成 `overall-design.md`（无需冗余全局方案文件）"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn stage_dispatch_with_scope_filters_stages_and_incremental_recompute_injects_scope() {
        let base = std::env::temp_dir().join(format!("arbiter-scope-stage-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let hub = base.join("hub");
        let repo_a = base.join("repo-a");
        let prompt_dir = base.join("prompts");
        fs::create_dir_all(hub.join("openspec/changes/stage-demo")).unwrap();
        fs::create_dir_all(&repo_a).unwrap();

        let ctx = RepoScopeDispatchContext {
            candidate_repos: vec![make_candidate("extra-svc", false)],
            auto_mount_missing_repos: true,
        };

        for non_plan_stage in ["proposal", "apply"] {
            let (p, _) = prepare_openspec_stage_dispatch_ex_with_scope(
                &hub,
                "stage-demo",
                non_plan_stage,
                &prompt_dir,
                None,
                &[("repo-a".to_string(), repo_a.clone())],
                None,
                Some(&ctx),
            )
            .unwrap();
            let body = fs::read_to_string(&p).unwrap();
            assert!(
                !body.contains("未挂载候选仓清单"),
                "stage {non_plan_stage} must not include candidate repo audit"
            );
            assert!(
                !body.contains("单→多仓自动扩展说明"),
                "stage {non_plan_stage} must not include multi-repo expansion hint"
            );
        }

        for plan_stage in ["design", "specs", "tasks", "test-plan"] {
            let (p, _) = prepare_openspec_stage_dispatch_ex_with_scope(
                &hub,
                "stage-demo",
                plan_stage,
                &prompt_dir,
                None,
                &[("repo-a".to_string(), repo_a.clone())],
                None,
                Some(&ctx),
            )
            .unwrap();
            let body = fs::read_to_string(&p).unwrap();
            assert!(
                body.contains("未挂载候选仓清单"),
                "stage {plan_stage} should include candidate repo audit"
            );
            assert!(body.contains("`extra-svc`"));
            assert!(!body.contains("## 1. 系统边界与各子仓职责划分矩阵"));
            assert!(!body.contains("单→多仓自动扩展说明"));
        }

        let (p_overall, _) = prepare_openspec_stage_dispatch_ex_with_scope(
            &hub,
            "stage-demo",
            "overall-design",
            &prompt_dir,
            None,
            &[("repo-a".to_string(), repo_a.clone())],
            None,
            Some(&ctx),
        )
        .unwrap();
        let body_overall = fs::read_to_string(&p_overall).unwrap();
        assert!(body_overall.contains("未挂载候选仓清单"));
        assert!(body_overall.contains("`extra-svc`"));
        assert!(!body_overall.contains("## 1. 系统边界与各子仓职责划分矩阵"));
        assert!(body_overall.contains("单仓全局方案禁令"));

        let (p_inc, _) = prepare_openspec_incremental_recompute_dispatch_with_scope(
            Some(&prompt_dir),
            "stage-demo",
            1,
            2,
            "-old\n+new",
            "",
            "1.1 [x] done",
            &[("repo-a".to_string(), repo_a)],
            Some("repo-a"),
            None,
            Some(&ctx),
        )
        .unwrap();
        let body_inc = fs::read_to_string(&p_inc).unwrap();
        assert!(body_inc.contains("未挂载候选仓清单"));
        assert!(body_inc.contains("`extra-svc`"));
        assert!(!body_inc.contains("## 1. 系统边界与各子仓职责划分矩阵"));
        assert!(body_inc.contains("单→多仓自动扩展说明"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn bug_loop_dispatches_regression_case_and_fingerprint() {
        let base = std::env::temp_dir().join(format!("arbiter-bugloop-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let change_dir = base.join("openspec").join("changes").join("chg");
        fs::create_dir_all(&change_dir).unwrap();
        fs::write(change_dir.join("tasks.md"), "- [ ] 1.1 a\n").unwrap();

        let fp1 = openspec_docs_fingerprint(&base, "chg", &[]);
        assert_ne!(fp1, 0);
        assert_eq!(fp1, openspec_docs_fingerprint(&base, "chg", &[]));
        assert_eq!(fp1, compute_change_dir_fingerprint(&base, "chg"));
        fs::write(change_dir.join("tasks.md"), "- [ ] 1.1 a\n- [ ] 1.2 bb\n").unwrap();
        assert_ne!(fp1, openspec_docs_fingerprint(&base, "chg", &[]));

        assert!(openspec_critic_report_clause().contains("arbiter-ctl spec critic pass"));
        assert!(openspec_critic_report_clause().contains("spec critic block"));

        let prompt_dir = base.join("prompts");
        let (_, msg) = prepare_openspec_task_dispatch(
            None, None, "9.1", "Bug 修复", "[Bug][P1] 修复 BUG-3：x", None, &prompt_dir,
        )
        .unwrap();
        assert!(msg.contains("spec bug escalate"));
        let body = fs::read_to_string(prompt_dir.join("task-9.1.md")).unwrap();
        assert!(body.contains("严禁偏离现有方案"));
        let (_, msg_n) =
            prepare_openspec_task_dispatch(None, None, "9.2", "g", "普通任务", None, &prompt_dir).unwrap();
        assert!(!msg_n.contains("escalate"));

        let (p_tri, m_tri) =
            prepare_openspec_bug_triage_dispatch(Some(&base), "chg", 3, "列表错位", &[], None).unwrap();
        assert!(fs::read_to_string(p_tri).unwrap().contains("--kind impl|design|requirement|invalid"));
        assert!(m_tri.contains("spec bug triage 3"));

        let bugs = vec![(3, "a".to_string()), (4, "b".to_string())];
        let (p_rev, m_rev) =
            prepare_openspec_bug_design_revision_dispatch(Some(&base), "chg", &bugs, &[], None).unwrap();
        let rev = fs::read_to_string(p_rev).unwrap();
        for k in ["BUG-3", "BUG-4", "--bug <id>", "Mermaid", "spec validate", "spec sync-design"] {
            assert!(rev.contains(k), "{k}");
        }
        assert!(m_rev.contains("BUG-3、BUG-4"));

        let (p_inc, _) = prepare_openspec_incremental_recompute_dispatch_with_bugs(
            Some(&base), "chg", 1, 2, "", "", "", &[], None, None, None, &[(7, "需求缺".to_string())],
        )
        .unwrap();
        assert!(fs::read_to_string(p_inc).unwrap().contains("BUG-7：需求缺"));
        let (p_inc0, _) = prepare_openspec_incremental_recompute_dispatch_with_bugs(
            Some(&base), "chg", 1, 3, "", "", "", &[], None, None, None, &[],
        )
        .unwrap();
        assert!(!fs::read_to_string(p_inc0).unwrap().contains("未关闭的需求类 Bug"));

        let row = render_bug_regression_case(3, "a|b", Some("2.1"), Some("9.1"));
        assert!(row.starts_with("| TC-BUG-3 |") && row.ends_with("|\n"));
        assert!(row.contains("a\\|b") && row.contains("#2.1") && row.contains("#9.1"));
        assert!(!render_bug_regression_case(4, "t", None, None).contains("关联任务"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn docs_sha256_dedup_ignores_tasks_and_mtime_and_matches_legacy() {
        let base = std::env::temp_dir().join(format!(
            "arbiter-docs-sha256-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let hub_change = base.join("hub").join("openspec").join("changes").join("chg-1");
        let sub_a = base.join("repo-a").join("openspec").join("changes").join("chg-1");
        let sub_b = base.join("repo-b").join("openspec").join("changes").join("chg-1");
        let missing = base.join("missing").join("openspec").join("changes").join("chg-1");

        // 1. 无文件时全部返回 None
        assert_eq!(compute_effective_design_docs_sha256(&[], None), None);
        assert_eq!(
            compute_effective_design_docs_sha256(&[("missing".to_string(), missing.clone())], None),
            None
        );
        assert_eq!(
            compute_matching_legacy_effective_design_docs_sha256(&[], None, "legacy"),
            None
        );
        assert_eq!(
            compute_validate_docs_sha256(&base.join("hub"), "chg-1", &[missing.clone()]),
            None
        );

        // 2. 仅存在被排除文件时返回 None
        fs::create_dir_all(hub_change.join("bugs")).unwrap();
        fs::write(hub_change.join("tasks.md"), "- [ ] 1.1 todo\n").unwrap();
        fs::write(hub_change.join("bugs").join("bug-1.md"), "bug\n").unwrap();
        assert_eq!(
            compute_validate_docs_sha256(&base.join("hub"), "chg-1", &[]),
            None
        );
        fs::write(hub_change.join("proposal.md"), "# Proposal\n").unwrap();
        assert_eq!(
            compute_effective_design_docs_sha256(
                &[("hub".to_string(), hub_change.clone())],
                Some(&hub_change),
            ),
            None
        );
        // legacy 含 tasks.md，此时应有值且无 v3: 前缀
        let legacy_only_tasks = compute_matching_legacy_effective_design_docs_sha256(
            &[("hub".to_string(), hub_change.clone())],
            Some(&hub_change),
            "legacy",
        )
        .unwrap();
        assert!(!legacy_only_tasks.starts_with(DESIGN_DOCS_FINGERPRINT_PREFIX));

        // 3. 构造多仓与重复/别名路径输入
        fs::create_dir_all(sub_a.join("specs").join("api")).unwrap();
        fs::create_dir_all(sub_b.join("specs").join("core")).unwrap();
        fs::write(hub_change.join("overall-design.md"), "# Overall\n").unwrap();
        fs::write(sub_a.join("design.md"), "# Design A\n").unwrap();
        fs::write(sub_a.join("test-plan.md"), "# Plan A\n").unwrap();
        fs::write(sub_a.join("tasks.md"), "- [ ] 2.1 sub a\n").unwrap();
        fs::write(sub_a.join("specs").join("api").join("spec.md"), "## API\n").unwrap();
        fs::write(sub_a.join("config-changes.toml"), "k = \"v\"\n").unwrap();
        fs::write(sub_b.join("design.md"), "# Design B\n").unwrap();
        fs::write(sub_b.join("specs").join("core").join("spec.md"), "## Core\n").unwrap();

        let alias_sub_a = sub_a.join(".").join("..").join("chg-1");
        let design_base = compute_effective_design_docs_sha256(
            &[
                ("repo-a".to_string(), sub_a.clone()),
                ("repo-b".to_string(), sub_b.clone()),
            ],
            None,
        )
        .unwrap();
        assert!(design_base.starts_with(DESIGN_DOCS_FINGERPRINT_PREFIX));
        // 乱序 + 重复 + 别名路径输入一致
        let design_dup = compute_effective_design_docs_sha256(
            &[
                ("repo-b".to_string(), sub_b.clone()),
                ("repo-a".to_string(), alias_sub_a.clone()),
                ("repo-a".to_string(), sub_a.clone()),
                ("missing".to_string(), missing),
            ],
            None,
        );
        assert_eq!(design_dup.as_deref(), Some(design_base.as_str()));

        let validate_base = compute_validate_docs_sha256(
            &base.join("hub"),
            "chg-1",
            &[sub_a.clone(), sub_b.clone()],
        )
        .unwrap();
        assert!(!validate_base.starts_with(DESIGN_DOCS_FINGERPRINT_PREFIX));
        // 把 hub_change、alias_sub_a、重复 sub_b 混入 extra_change_dirs，结果必须完全一致
        let validate_dup = compute_validate_docs_sha256(
            &base.join("hub"),
            "chg-1",
            &[sub_b.clone(), alias_sub_a, hub_change.clone(), sub_a.clone()],
        );
        assert_eq!(validate_dup.as_deref(), Some(validate_base.as_str()));

        // 4. 修改 tasks.md：两类新 SHA-256 不变，legacy 与 1.5s 指纹变化
        let legacy_before = compute_matching_legacy_effective_design_docs_sha256(
            &[
                ("repo-a".to_string(), sub_a.clone()),
                ("repo-b".to_string(), sub_b.clone()),
            ],
            None,
            "legacy",
        )
        .unwrap();
        let fp_before = compute_change_dir_fingerprint_multi(
            &base.join("hub"),
            "chg-1",
            &[sub_a.clone(), sub_b.clone()],
        );
        fs::write(sub_a.join("tasks.md"), "- [x] 2.1 sub a\n- [ ] 2.2 extra\n").unwrap();
        let fp_after_tasks = compute_change_dir_fingerprint_multi(
            &base.join("hub"),
            "chg-1",
            &[sub_a.clone(), sub_b.clone()],
        );
        assert_ne!(fp_before, fp_after_tasks);
        assert_eq!(
            compute_effective_design_docs_sha256(
                &[
                    ("repo-a".to_string(), sub_a.clone()),
                    ("repo-b".to_string(), sub_b.clone()),
                ],
                None,
            )
            .as_deref(),
            Some(design_base.as_str())
        );
        assert_eq!(
            compute_validate_docs_sha256(
                &base.join("hub"),
                "chg-1",
                &[sub_a.clone(), sub_b.clone()],
            )
            .as_deref(),
            Some(validate_base.as_str())
        );
        let legacy_after = compute_matching_legacy_effective_design_docs_sha256(
            &[
                ("repo-a".to_string(), sub_a.clone()),
                ("repo-b".to_string(), sub_b.clone()),
            ],
            None,
            "legacy",
        )
        .unwrap();
        assert_ne!(legacy_before, legacy_after);

        // 5. 仅修改 mtime（内容不变）：两类 SHA-256 不变，1.5s 指纹变化
        let bumped_mtime = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        fs::OpenOptions::new()
            .write(true)
            .open(sub_a.join("design.md"))
            .unwrap()
            .set_modified(bumped_mtime)
            .unwrap();
        let fp_after_mtime = compute_change_dir_fingerprint_multi(
            &base.join("hub"),
            "chg-1",
            &[sub_a.clone(), sub_b.clone()],
        );
        assert_ne!(fp_after_tasks, fp_after_mtime);
        assert_eq!(
            compute_effective_design_docs_sha256(
                &[
                    ("repo-a".to_string(), sub_a.clone()),
                    ("repo-b".to_string(), sub_b.clone()),
                ],
                None,
            )
            .as_deref(),
            Some(design_base.as_str())
        );
        assert_eq!(
            compute_validate_docs_sha256(
                &base.join("hub"),
                "chg-1",
                &[sub_a.clone(), sub_b.clone()],
            )
            .as_deref(),
            Some(validate_base.as_str())
        );

        // 6. 验证 legacy 算法精确等价性
        let expected_legacy_payload = [
            "repo-a",
            "design.md",
            "# Design A\n",
            "repo-a",
            "specs/api/spec.md",
            "## API\n",
            "repo-a",
            "tasks.md",
            "- [x] 2.1 sub a\n- [ ] 2.2 extra\n",
            "repo-a",
            "test-plan.md",
            "# Plan A\n",
            "repo-b",
            "design.md",
            "# Design B\n",
            "repo-b",
            "specs/core/spec.md",
            "## Core\n",
        ]
        .into_iter()
        .map(|s| format!("{s}\0"))
        .collect::<String>();
        assert_eq!(legacy_after, compute_sha256_hex(&expected_legacy_payload));

        // 7. 修改 proposal.md 与 config-changes.*：仅 validate SHA-256 变化，design SHA-256 不变
        fs::write(hub_change.join("proposal.md"), "# Proposal v2\n").unwrap();
        assert_eq!(
            compute_effective_design_docs_sha256(
                &[
                    ("repo-a".to_string(), sub_a.clone()),
                    ("repo-b".to_string(), sub_b.clone()),
                ],
                None,
            )
            .as_deref(),
            Some(design_base.as_str())
        );
        let validate_after_proposal = compute_validate_docs_sha256(
            &base.join("hub"),
            "chg-1",
            &[sub_a.clone(), sub_b.clone()],
        )
        .unwrap();
        assert_ne!(validate_base, validate_after_proposal);

        fs::write(sub_a.join("config-changes.toml"), "k = \"v2\"\n").unwrap();
        let validate_after_cfg = compute_validate_docs_sha256(
            &base.join("hub"),
            "chg-1",
            &[sub_a, sub_b],
        )
        .unwrap();
        assert_ne!(validate_after_proposal, validate_after_cfg);

        // 8. is_legacy_design_docs_fingerprint 边界
        assert!(!is_legacy_design_docs_fingerprint(""));
        assert!(!is_legacy_design_docs_fingerprint("   "));
        assert!(is_legacy_design_docs_fingerprint("deadbeef1234"));
        assert!(is_legacy_design_docs_fingerprint(&legacy_after));
        assert!(!is_legacy_design_docs_fingerprint(&design_base));
        assert!(is_legacy_design_docs_fingerprint("v2:0000"));
        assert!(!is_legacy_design_docs_fingerprint("v3:0000"));

        let _ = fs::remove_dir_all(&base);
    }
}
