use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use uuid::Uuid;

use crate::model::{
    BranchNamingConfig, MountedSubRepo, RepoMeta, RootProject, Workspace, WorkspaceKind,
    WorktreeSpec,
};

/// 扫描根项目并识别其下全部子 Git 仓库与存量 .worktrees
pub fn discover_project(root_path: &Path) -> Result<(RootProject, Vec<Workspace>)> {
    let canonical = crate::canonicalize_clean(root_path)
        .with_context(|| format!("无法规范化根项目路径: {}", root_path.display()))?;
    if !canonical.is_dir() {
        bail!("根项目路径不是目录: {}", canonical.display());
    }

    let name = canonical
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "project".to_string());

    let project_id = Uuid::new_v4();
    let mut project = RootProject {
        id: project_id,
        name,
        root_path: canonical,
        discovered_repos: Vec::new(),
        repo_base_branches: HashMap::new(),
        spec_hub: None,
        branch_naming: BranchNamingConfig::default(),
        commit_template: None,
    };
    let workspaces = refresh_project(&mut project)?;
    Ok((project, workspaces))
}

/// 重新扫描根项目子仓库并反推 .worktrees 下的存量 Worktree 工作区
pub fn refresh_project(project: &mut RootProject) -> Result<Vec<Workspace>> {
    if crate::is_home_root(&project.root_path) {
        project.discovered_repos.clear();
        return scan_existing_worktrees(project);
    }
    project.discovered_repos = rescan_project_repos(&project.root_path, &project.discovered_repos)?;

    let worktrees = scan_existing_worktrees(project)?;
    Ok(worktrees)
}

/// 按 10 层上限重扫子仓库，并复用已有路径的默认分支缓存。
pub fn rescan_project_repos(root_path: &Path, existing: &[RepoMeta]) -> Result<Vec<RepoMeta>> {
    if crate::is_home_root(root_path) {
        return Ok(Vec::new());
    }
    let root = crate::canonicalize_clean(root_path)
        .with_context(|| format!("无法规范化根项目路径: {}", root_path.display()))?;
    let existing = existing
        .iter()
        .map(|repo| (repo.abs_path.clone(), repo.default_branch.clone()))
        .collect::<HashMap<_, _>>();
    let mut repos = Vec::new();
    scan_git_repos(&root, &root, 0, &existing, &mut repos)?;
    let worker_count = std::thread::available_parallelism()
        .map_or(1, |count| count.get().min(8));
    let chunk_size = repos.len().div_ceil(worker_count);
    if chunk_size > 0 {
        std::thread::scope(|scope| {
            for chunk in repos.chunks_mut(chunk_size) {
                scope.spawn(move || {
                    for repo in chunk.iter_mut().filter(|repo| repo.default_branch.is_empty()) {
                        repo.default_branch = detect_default_branch(&repo.abs_path);
                    }
                });
            }
        });
    }
    repos.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(repos)
}

/// 递归发现 Git 源仓库（最多 10 层，跳过符号链接与常见构建目录）。
fn scan_git_repos(
    root: &Path,
    dir: &Path,
    depth: usize,
    existing: &HashMap<PathBuf, String>,
    out: &mut Vec<RepoMeta>,
) -> Result<()> {
    if depth > 10 {
        return Ok(());
    }

    let git_entry = dir.join(".git");
    if let Ok(metadata) = fs::symlink_metadata(&git_entry) {
        // `.git` 文件也表示仓库边界，但 worktree 本身不是可发现的源仓库。
        if metadata.is_dir() {
            let rel = dir.strip_prefix(root).unwrap_or(dir).to_path_buf();
            let name = dir
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "root".to_string());
            let default_branch = existing.get(dir).cloned().unwrap_or_default();
            out.push(RepoMeta {
                name,
                rel_path: if rel.as_os_str().is_empty() {
                    PathBuf::from(".")
                } else {
                    rel
                },
                abs_path: dir.to_path_buf(),
                default_branch,
            });
        }
        return Ok(());
    }

    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return Ok(()),
    };

    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let path = entry.path();
        let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if matches!(
            fname,
            ".git" | ".worktrees" | "node_modules" | "target" | "dist" | ".idea"
        ) || fname.starts_with('.')
        {
            continue;
        }
        scan_git_repos(root, &path, depth + 1, existing, out)?;
    }
    Ok(())
}

/// 探测源仓库基准分支：origin/HEAD -> master -> main -> 当前 HEAD
pub fn detect_default_branch(repo_dir: &Path) -> String {
    if let Some(sym) = run_git_capture(
        repo_dir,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    ) && let Some(branch) = sym.strip_prefix("origin/")
    {
        return branch.to_string();
    }
    for candidate in ["master", "main"] {
        if run_git_capture(repo_dir, &["rev-parse", "--verify", "--quiet", candidate]).is_some() {
            return candidate.to_string();
        }
    }
    run_git_capture(repo_dir, &["rev-parse", "--abbrev-ref", "HEAD"])
        .filter(|b| b != "HEAD")
        .unwrap_or_else(|| "main".to_string())
}

/// 扫描 <root>/.worktrees/*，通过 .git 指针文件反推子仓库与分支
pub fn scan_existing_worktrees(project: &RootProject) -> Result<Vec<Workspace>> {
    let wt_root = project.root_path.join(".worktrees");
    if !wt_root.is_dir() {
        return Ok(Vec::new());
    }

    let mut result = Vec::new();
    let entries = fs::read_dir(&wt_root)
        .with_context(|| format!("无法读取 .worktrees 目录: {}", wt_root.display()))?;

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    for entry in entries.flatten() {
        let container_dir = entry.path();
        if !container_dir.is_dir() {
            continue;
        }
        let Some(name) = container_dir.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }

        let mounted_repos = scan_worktree_container(&container_dir);
        if mounted_repos.is_empty() && is_ignorable_empty_worktree_container(&container_dir) {
            let _ = fs::remove_dir_all(&container_dir);
            continue;
        }
        let branch_name = mounted_repos
            .first()
            .map(|r| r.branch.clone())
            .unwrap_or_else(|| name.to_string());

        result.push(Workspace {
            id: Uuid::new_v4(),
            project_id: project.id,
            name: name.to_string(),
            kind: WorkspaceKind::Physical {
                path: container_dir,
                worktree_spec: Some(WorktreeSpec {
                    branch_name,
                    change_slug: None,
                    change_id: None,
                    primary_repo: None,
                    ref_repos: Vec::new(),
                    mounted_repos,
                }),
            },
            is_default: false,
            system_prompt: String::new(),
            created_at: now,
        });
    }

    result.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(result)
}

fn is_ignorable_empty_worktree_container(container_dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(container_dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !matches!(
            name.as_str(),
            ".DS_Store" | "Thumbs.db" | ".idea" | ".openidea"
        ) {
            return false;
        }
    }
    true
}

/// 扫描单个 Worktree 容器目录内部已挂载的子仓库列表
pub fn scan_worktree_container(container_dir: &Path) -> Vec<MountedSubRepo> {
    let mut mounted = Vec::new();
    let Ok(entries) = fs::read_dir(container_dir) else {
        return mounted;
    };

    for entry in entries.flatten() {
        let sub_dir = entry.path();
        if !sub_dir.is_dir() {
            continue;
        }
        let Some(repo_name) = sub_dir.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if repo_name.starts_with('.') {
            continue;
        }
        let dot_git = sub_dir.join(".git");
        if !dot_git.exists() {
            continue;
        }

        let origin_repo_path =
            resolve_worktree_origin(&sub_dir, &dot_git).unwrap_or_else(|| sub_dir.clone());
        let branch = run_git_capture(&sub_dir, &["rev-parse", "--abbrev-ref", "HEAD"])
            .unwrap_or_else(|| "HEAD".to_string());

        mounted.push(MountedSubRepo {
            repo_name: repo_name.to_string(),
            origin_repo_path,
            worktree_path: sub_dir,
            branch,
            is_spec_hub: false,
            spec_change_slug: None,
            base_branch: None,
            base_origin: None,
        });
    }

    mounted.sort_by(|a, b| a.repo_name.cmp(&b.repo_name));
    mounted
}

/// 保留旧 MountedSubRepo 与 SpecHub 配置的元数据标记（避免扫描覆盖）
pub(crate) fn preserve_mounted_repo_metadata(
    project: &RootProject,
    fresh: &mut [MountedSubRepo],
    previous: &[MountedSubRepo],
) {
    let hub_path_canon = project.spec_hub.as_ref().and_then(|h| {
        crate::canonicalize_clean(&h.path)
            .ok()
            .or_else(|| Some(h.path.clone()))
    });

    for repo in fresh.iter_mut() {
        if let Some(old) = previous.iter().find(|p| p.repo_name == repo.repo_name) {
            repo.is_spec_hub = old.is_spec_hub;
            if repo.spec_change_slug.is_none() {
                repo.spec_change_slug = old.spec_change_slug.clone();
            }
            if repo.base_branch.is_none() {
                repo.base_branch = old.base_branch.clone();
                repo.base_origin = old.base_origin.clone();
            } else if repo.base_origin.is_none() && repo.base_branch == old.base_branch {
                repo.base_origin = old.base_origin.clone();
            }
        }
        if !repo.is_spec_hub
            && let Some(hub) = project.spec_hub.as_ref()
        {
            let match_by_name = hub.repo_name.as_deref() == Some(repo.repo_name.as_str());
            let match_by_path = hub_path_canon.as_ref().is_some_and(|hp| {
                crate::canonicalize_clean(&repo.origin_repo_path)
                    .ok()
                    .as_ref()
                    == Some(hp)
                    || &repo.origin_repo_path == hp
            });
            if match_by_name || match_by_path {
                repo.is_spec_hub = true;
            }
        }
    }
}

fn resolve_worktree_origin(worktree_dir: &Path, dot_git: &Path) -> Option<PathBuf> {
    if dot_git.is_file()
        && let Ok(content) = fs::read_to_string(dot_git)
    {
        for line in content.lines() {
            if let Some(raw) = line.strip_prefix("gitdir:") {
                let raw_path = Path::new(raw.trim());
                let resolved = if raw_path.is_absolute() {
                    raw_path.to_path_buf()
                } else {
                    worktree_dir.join(raw_path)
                };
                // 常见格式: <origin>/.git/worktrees/<name>
                let mut cur = resolved.as_path();
                while let Some(parent) = cur.parent() {
                    if cur.file_name().and_then(|s| s.to_str()) == Some(".git") {
                        return Some(parent.to_path_buf());
                    }
                    cur = parent;
                }
            }
        }
    }

    // 回退使用 git rev-parse --git-common-dir
    let common = run_git_capture(worktree_dir, &["rev-parse", "--git-common-dir"])?;
    let common_path = Path::new(&common);
    let abs = if common_path.is_absolute() {
        common_path.to_path_buf()
    } else {
        crate::canonicalize_clean(&worktree_dir.join(common_path)).ok()?
    };
    if abs.file_name().and_then(|s| s.to_str()) == Some(".git") {
        abs.parent().map(|p| p.to_path_buf())
    } else {
        Some(abs)
    }
}

pub(crate) fn run_git_capture(dir: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}
