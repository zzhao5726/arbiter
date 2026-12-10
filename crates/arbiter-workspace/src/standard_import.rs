//! 测试版从正式版目录只读扫描与纯结构增量幂等导入模块

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use uuid::Uuid;

use crate::model::{WorkspaceKind, WorkspaceRegistry};
use crate::store::ProjectStore;

/// 正式版可导入项目只读预览条目
#[derive(Debug, Clone)]
pub struct StandardImportProjectPreview {
    pub project_id: Uuid,
    pub name: String,
    pub root_path: PathBuf,
    pub workspace_count: usize,
    pub already_imported: bool,
}

/// 正式版只读扫描结果
#[derive(Debug, Clone)]
pub struct StandardImportScanResult {
    pub source_home: PathBuf,
    pub projects: Vec<StandardImportProjectPreview>,
}

/// 正式版增量导入执行报告
#[derive(Debug, Clone, Default)]
pub struct StandardImportReport {
    pub imported_projects: usize,
    pub merged_projects: usize,
    pub imported_workspaces: usize,
    pub merged_workspaces: usize,
    pub first_imported_default_workspace_id: Option<Uuid>,
    pub affected_workspace_ids: Vec<Uuid>,
}

fn same_path(a: &Path, b: &Path) -> bool {
    crate::paths_equal_normalized(a, b)
}

fn ensure_distinct_homes(source_home: &Path, target_home: &Path) -> Result<()> {
    if same_path(source_home, target_home) {
        bail!("当前目录与正式版目录相同，拒绝自导入");
    }
    Ok(())
}

/// 纯只读扫描正式版目录，生成可供勾选导入的项目与工作空间结构预览
pub fn scan_standard_flavor_for_import(
    source_home: &Path,
    target_home: &Path,
    target_registry: &WorkspaceRegistry,
) -> Result<StandardImportScanResult> {
    ensure_distinct_homes(source_home, target_home)?;

    let Some(src_registry) = ProjectStore::load_registry_readonly(source_home)? else {
        return Ok(StandardImportScanResult {
            source_home: source_home.to_path_buf(),
            projects: Vec::new(),
        });
    };

    let mut workspace_counts: HashMap<Uuid, usize> = HashMap::new();
    for ws in &src_registry.workspaces {
        *workspace_counts.entry(ws.project_id).or_default() += 1;
    }

    let mut previews = Vec::with_capacity(src_registry.projects.len());
    for proj in &src_registry.projects {
        let workspace_count = workspace_counts.get(&proj.id).copied().unwrap_or(0);
        let already_imported = target_registry
            .projects
            .iter()
            .any(|dst| same_path(&dst.root_path, &proj.root_path));

        previews.push(StandardImportProjectPreview {
            project_id: proj.id,
            name: proj.name.clone(),
            root_path: proj.root_path.clone(),
            workspace_count,
            already_imported,
        });
    }

    Ok(StandardImportScanResult {
        source_home: source_home.to_path_buf(),
        projects: previews,
    })
}

/// 从正式版目录按勾选项目只读增量合并入当前唯一 `ProjectStore` 实例并落盘保存
pub fn import_selected_from_standard(
    source_home: &Path,
    target_home: &Path,
    dst_store: &mut ProjectStore,
    selected_project_ids: &HashSet<Uuid>,
) -> Result<StandardImportReport> {
    ensure_distinct_homes(source_home, target_home)?;
    let mut report = StandardImportReport::default();
    if selected_project_ids.is_empty() {
        return Ok(report);
    }

    let Some(src_registry) = ProjectStore::load_registry_readonly(source_home)? else {
        return Ok(report);
    };

    let mut affected_set: HashSet<Uuid> = HashSet::new();

    for src_proj in &src_registry.projects {
        if !selected_project_ids.contains(&src_proj.id) {
            continue;
        }

        let dst_pid = if let Some(dst_proj) = dst_store
            .registry
            .projects
            .iter_mut()
            .find(|p| same_path(&p.root_path, &src_proj.root_path))
        {
            if dst_proj.spec_hub.is_none() {
                dst_proj.spec_hub = src_proj.spec_hub.clone();
            }
            if dst_proj.discovered_repos.is_empty() && !src_proj.discovered_repos.is_empty() {
                dst_proj.discovered_repos = src_proj.discovered_repos.clone();
            }
            for (k, v) in &src_proj.repo_base_branches {
                dst_proj
                    .repo_base_branches
                    .entry(k.clone())
                    .or_insert_with(|| v.clone());
            }
            if dst_proj.commit_template.is_none() {
                dst_proj.commit_template = src_proj.commit_template.clone();
            }
            report.merged_projects += 1;
            dst_proj.id
        } else {
            let pid = if dst_store
                .registry
                .projects
                .iter()
                .any(|p| p.id == src_proj.id)
            {
                Uuid::new_v4()
            } else {
                src_proj.id
            };
            let mut cloned = src_proj.clone();
            cloned.id = pid;
            dst_store.registry.projects.push(cloned);
            report.imported_projects += 1;
            pid
        };

        dst_store.ensure_default_workspaces();
        let dst_default_ws_id = dst_store
            .registry
            .workspaces
            .iter()
            .find(|w| w.project_id == dst_pid && w.is_default_virtual())
            .map(|w| w.id)
            .context("未能初始化目标项目默认虚拟工作空间")?;

        for src_ws in src_registry
            .workspaces
            .iter()
            .filter(|w| w.project_id == src_proj.id)
        {
            let dst_ws_id = if src_ws.is_default_virtual() {
                if report.first_imported_default_workspace_id.is_none() {
                    report.first_imported_default_workspace_id = Some(dst_default_ws_id);
                }
                report.merged_workspaces += 1;
                dst_default_ws_id
            } else {
                match &src_ws.kind {
                    WorkspaceKind::Physical {
                        path: src_path,
                        worktree_spec: src_spec,
                    } => {
                        if let Some(existing) = dst_store.registry.workspaces.iter_mut().find(|w| {
                            w.project_id == dst_pid
                                && matches!(
                                    &w.kind,
                                    WorkspaceKind::Physical { path, .. } if same_path(path, src_path)
                                )
                        }) {
                            if let (
                                WorkspaceKind::Physical {
                                    worktree_spec: Some(dst_spec),
                                    ..
                                },
                                Some(src_wt),
                            ) = (&mut existing.kind, src_spec)
                            {
                                for dst_repo in &mut dst_spec.mounted_repos {
                                    if dst_repo.base_branch.is_none()
                                        && let Some(src_repo) = src_wt
                                            .mounted_repos
                                            .iter()
                                            .find(|r| r.repo_name == dst_repo.repo_name)
                                    {
                                        dst_repo.base_branch = src_repo.base_branch.clone();
                                        dst_repo.base_origin = src_repo.base_origin.clone();
                                    }
                                }
                            }
                            report.merged_workspaces += 1;
                            existing.id
                        } else {
                            let ws_id = Uuid::new_v4();
                            let mut cloned = src_ws.clone();
                            cloned.id = ws_id;
                            cloned.project_id = dst_pid;
                            cloned.is_default = false;
                            dst_store.registry.workspaces.push(cloned);
                            report.imported_workspaces += 1;
                            ws_id
                        }
                    }
                    WorkspaceKind::Virtual => {
                        if let Some(existing) = dst_store.registry.workspaces.iter().find(|w| {
                            w.project_id == dst_pid
                                && matches!(w.kind, WorkspaceKind::Virtual)
                                && !w.is_default
                                && w.name == src_ws.name
                        }) {
                            report.merged_workspaces += 1;
                            existing.id
                        } else {
                            let ws_id = Uuid::new_v4();
                            let mut cloned = src_ws.clone();
                            cloned.id = ws_id;
                            cloned.project_id = dst_pid;
                            cloned.is_default = false;
                            dst_store.registry.workspaces.push(cloned);
                            report.imported_workspaces += 1;
                            ws_id
                        }
                    }
                }
            };

            if affected_set.insert(dst_ws_id) {
                report.affected_workspace_ids.push(dst_ws_id);
            }
        }
    }

    dst_store.save()?;
    Ok(report)
}
