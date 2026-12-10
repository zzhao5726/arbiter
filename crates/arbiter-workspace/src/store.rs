use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::arbiter_home;
use crate::model::{
    BaseRefOrigin, BranchNamingConfig, DEFAULT_WORKSPACE_NAME, RootProject, SpecHubConfig,
    Workspace, WorkspaceKind, WorkspaceRegistry,
};
use crate::scanner::{discover_project, preserve_mounted_repo_metadata, refresh_project};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WorktreeBaseEntry {
    branch: String,
    #[serde(default)]
    origin: Option<BaseRefOrigin>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum WorktreeBaseEntryCompat {
    Plain(String),
    Object {
        branch: String,
        #[serde(default)]
        origin: Option<BaseRefOrigin>,
        #[serde(default)]
        remote: Option<String>,
    },
}

impl WorktreeBaseEntryCompat {
    fn into_branch_and_origin(self) -> (Option<String>, Option<BaseRefOrigin>) {
        match self {
            WorktreeBaseEntryCompat::Plain(branch) => {
                let clean = branch.trim().to_string();
                ((!clean.is_empty()).then_some(clean), None)
            }
            WorktreeBaseEntryCompat::Object {
                branch,
                origin,
                remote,
            } => {
                let clean = branch.trim().to_string();
                if clean.is_empty() {
                    return (None, None);
                }
                let resolved_origin = origin.or_else(|| {
                    remote
                        .map(|r| r.trim().to_string())
                        .filter(|r| !r.is_empty())
                        .map(|remote| BaseRefOrigin::Remote { remote })
                });
                (Some(clean), resolved_origin)
            }
        }
    }
}

/// 本地 projects.json 注册表管理器
pub struct ProjectStore {
    registry_path: PathBuf,
    pub registry: WorkspaceRegistry,
}

impl ProjectStore {
    pub fn load_default() -> Result<Self> {
        let home = arbiter_home();
        Self::load_from_home(&home)
    }

    /// 纯只读加载指定根目录的注册表（绝不创建目录或写回源文件）
    pub fn load_registry_readonly(home: &Path) -> Result<Option<WorkspaceRegistry>> {
        let registry_path = home.join("projects.json");
        if !registry_path.exists() {
            return Ok(None);
        }
        let (registry, _, _) = read_and_hydrate_registry(home, &registry_path)?;
        Ok(Some(registry))
    }

    pub fn load_from_home(home: &Path) -> Result<Self> {
        fs::create_dir_all(home)
            .with_context(|| format!("创建 Arbiter 数据目录失败: {}", home.display()))?;
        let registry_path = home.join("projects.json");
        let (registry, mut cleaned, has_any_base) = if registry_path.exists() {
            read_and_hydrate_registry(home, &registry_path)?
        } else {
            (WorkspaceRegistry::default(), false, false)
        };

        let mut store = Self {
            registry_path,
            registry,
        };
        if store.ensure_default_workspaces() {
            cleaned = true;
        }
        let bases_path = home.join("worktree-bases.json");
        if cleaned {
            let _ = store.save();
        } else if !bases_path.exists() && has_any_base {
            let _ = store.save_worktree_bases();
        }
        Ok(store)
    }

    fn worktree_bases_path(&self) -> PathBuf {
        self.registry_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("worktree-bases.json")
    }

    fn save_worktree_bases(&self) -> Result<()> {
        let mut map: BTreeMap<String, BTreeMap<String, WorktreeBaseEntry>> = BTreeMap::new();
        for ws in &self.registry.workspaces {
            let Some(spec) = ws.worktree_spec() else {
                continue;
            };
            let mut repo_map: BTreeMap<String, WorktreeBaseEntry> = BTreeMap::new();
            for repo in &spec.mounted_repos {
                if let Some(branch) = repo
                    .base_branch
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    repo_map.insert(
                        repo.repo_name.clone(),
                        WorktreeBaseEntry {
                            branch: branch.to_string(),
                            origin: repo.base_origin.clone(),
                        },
                    );
                }
            }
            if !repo_map.is_empty() {
                map.insert(ws.id.to_string(), repo_map);
            }
        }
        let bytes =
            serde_json::to_vec_pretty(&map).context("序列化 worktree-bases.json 失败")?;
        crate::atomic_write_bytes(&self.worktree_bases_path(), &bytes, false).with_context(|| {
            format!(
                "写入伴生基准文件失败: {}",
                self.worktree_bases_path().display()
            )
        })?;
        Ok(())
    }

    pub fn save(&self) -> Result<()> {
        if let Some(parent) = self.registry_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let raw = serde_json::to_string_pretty(&self.registry)
            .context("序列化 WorkspaceRegistry 失败")?;
        fs::write(&self.registry_path, raw)
            .with_context(|| format!("写入注册表失败: {}", self.registry_path.display()))?;
        self.save_worktree_bases()?;
        Ok(())
    }

    /// 注册或同步一个物理根项目，并自动合并其下存量 .worktrees
    pub fn register_or_refresh_project(&mut self, root_path: &Path) -> Result<Uuid> {
        let normalized = crate::normalize_user_path(&root_path.to_string_lossy());
        let canonical = crate::canonicalize_clean(&normalized)
            .with_context(|| format!("根项目路径无效: {}", normalized.display()))?;

        if let Some(idx) = self
            .registry
            .projects
            .iter()
            .position(|p| p.root_path == canonical)
        {
            let mut project = self.registry.projects[idx].clone();
            let scanned_wts = refresh_project(&mut project)?;
            self.registry.projects[idx] = project;
            let project_id = self.registry.projects[idx].id;
            self.merge_scanned_worktrees(project_id, scanned_wts);
            self.ensure_default_workspaces();
            self.save()?;
            return Ok(project_id);
        }

        let (project, scanned_wts) = discover_project(&canonical)?;
        let project_id = project.id;
        self.registry.projects.push(project);
        self.merge_scanned_worktrees(project_id, scanned_wts);
        self.ensure_default_workspaces();

        self.save()?;
        Ok(project_id)
    }

    /// 确保每个项目都拥有唯一的内置「默认」虚拟工作空间，迁移历史「通用」空间且始终置顶第一位
    pub fn ensure_default_workspaces(&mut self) -> bool {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let project_ids: Vec<Uuid> = self.registry.projects.iter().map(|p| p.id).collect();
        let mut changed = false;

        for pid in project_ids {
            let mut items: Vec<Workspace> = self
                .registry
                .workspaces
                .iter()
                .filter(|w| w.project_id == pid)
                .cloned()
                .collect();

            let mut default_idx: Option<usize> = None;
            for (i, w) in items.iter_mut().enumerate() {
                if w.is_default_virtual() {
                    if default_idx.is_none() {
                        default_idx = Some(i);
                    } else {
                        w.is_default = false;
                        changed = true;
                    }
                } else if w.is_default {
                    w.is_default = false;
                    changed = true;
                }
            }

            if default_idx.is_none() {
                default_idx = items.iter().position(|w| {
                    matches!(w.kind, WorkspaceKind::Virtual) && {
                        let t = w.name.trim();
                        t == DEFAULT_WORKSPACE_NAME
                            || t == "通用"
                            || t.ends_with(" · 通用")
                            || t.ends_with(" · 默认")
                    }
                });
                if let Some(idx) = default_idx {
                    items[idx].is_default = true;
                    changed = true;
                }
            }

            let mut project_rebuilt = false;
            if let Some(idx) = default_idx {
                if items[idx].name != DEFAULT_WORKSPACE_NAME {
                    items[idx].name = DEFAULT_WORKSPACE_NAME.to_string();
                    changed = true;
                }
                if idx != 0 {
                    let def_ws = items.remove(idx);
                    items.insert(0, def_ws);
                    changed = true;
                    project_rebuilt = true;
                }
            } else {
                items.insert(
                    0,
                    Workspace {
                        id: Uuid::new_v4(),
                        project_id: pid,
                        name: DEFAULT_WORKSPACE_NAME.to_string(),
                        kind: WorkspaceKind::Virtual,
                        is_default: true,
                        system_prompt: String::new(),
                        created_at: now,
                    },
                );
                changed = true;
                project_rebuilt = true;
            }

            if changed || project_rebuilt {
                let mut next = Vec::with_capacity(self.registry.workspaces.len() + 1);
                let mut inserted = false;
                for w in self.registry.workspaces.drain(..) {
                    if w.project_id == pid {
                        if !inserted {
                            next.extend(items.drain(..));
                            inserted = true;
                        }
                    } else {
                        next.push(w);
                    }
                }
                if !inserted {
                    next.extend(items);
                }
                self.registry.workspaces = next;
            }
        }

        changed
    }

    /// 合并磁盘扫描出的 .worktrees（原地保留既有 UUID、展示名称、提示词、创建时间与排序，移除失效项并追加新增项）
    fn merge_scanned_worktrees(&mut self, project_id: Uuid, scanned: Vec<Workspace>) {
        let mut by_path: HashMap<PathBuf, Workspace> = HashMap::new();
        let mut scanned_order: Vec<PathBuf> = Vec::with_capacity(scanned.len());
        for wt in scanned {
            if let WorkspaceKind::Physical { path, .. } = &wt.kind {
                scanned_order.push(path.clone());
                by_path.insert(path.clone(), wt);
            }
        }

        let project_ref = self.get_project(project_id).cloned();
        let mut next_workspaces: Vec<Workspace> =
            Vec::with_capacity(self.registry.workspaces.len() + by_path.len());
        for existing in self.registry.workspaces.drain(..) {
            if existing.project_id == project_id
                && let WorkspaceKind::Physical {
                    path,
                    worktree_spec: Some(old_spec),
                } = &existing.kind
            {
                if let Some(mut fresh) = by_path.remove(path) {
                    fresh.id = existing.id;
                    fresh.name = existing.name;
                    fresh.created_at = existing.created_at;
                    fresh.system_prompt = existing.system_prompt;
                    if let WorkspaceKind::Physical {
                        worktree_spec: Some(fresh_spec),
                        ..
                    } = &mut fresh.kind
                    {
                        fresh_spec.change_slug = old_spec.change_slug.clone();
                        fresh_spec.change_id = old_spec.change_id.clone();
                        fresh_spec.primary_repo = old_spec.primary_repo.clone();
                        fresh_spec.ref_repos = old_spec.ref_repos.clone();
                        if let Some(proj) = &project_ref {
                            preserve_mounted_repo_metadata(
                                proj,
                                &mut fresh_spec.mounted_repos,
                                &old_spec.mounted_repos,
                            );
                        }
                    }
                    next_workspaces.push(fresh);
                }
            } else {
                next_workspaces.push(existing);
            }
        }

        for p in scanned_order {
            if let Some(new_wt) = by_path.remove(&p) {
                next_workspaces.push(new_wt);
            }
        }
        self.registry.workspaces = next_workspaces;
    }

    /// 拖拽重排根项目顺序并落盘保存
    pub fn reorder_project(&mut self, dragged_id: Uuid, target_id: Uuid) -> Result<bool> {
        if dragged_id == target_id {
            return Ok(false);
        }
        let Some(from) = self
            .registry
            .projects
            .iter()
            .position(|p| p.id == dragged_id)
        else {
            return Ok(false);
        };
        let Some(to) = self
            .registry
            .projects
            .iter()
            .position(|p| p.id == target_id)
        else {
            return Ok(false);
        };
        if from == to {
            return Ok(false);
        }
        let item = self.registry.projects.remove(from);
        self.registry.projects.insert(to, item);
        self.save()?;
        Ok(true)
    }

    /// 拖拽重排同一根项目下的工作空间顺序并落盘保存（target_id 为 None 时置顶）
    pub fn reorder_workspace(
        &mut self,
        project_id: Uuid,
        dragged_id: Uuid,
        target_id: Option<Uuid>,
    ) -> Result<bool> {
        if target_id == Some(dragged_id) {
            return Ok(false);
        }
        let slots: Vec<usize> = self
            .registry
            .workspaces
            .iter()
            .enumerate()
            .filter(|(_, w)| w.project_id == project_id)
            .map(|(i, _)| i)
            .collect();
        let mut items: Vec<Workspace> = slots
            .iter()
            .map(|&i| self.registry.workspaces[i].clone())
            .collect();
        let Some(from) = items.iter().position(|w| w.id == dragged_id) else {
            return Ok(false);
        };
        if items[from].is_default_virtual() {
            return Ok(false);
        }
        let min_to = usize::from(items.first().is_some_and(Workspace::is_default_virtual));
        let to = match target_id {
            Some(tid) => {
                let Some(idx) = items.iter().position(|w| w.id == tid) else {
                    return Ok(false);
                };
                idx.max(min_to)
            }
            None => min_to,
        };
        if from == to {
            return Ok(false);
        }
        let moved = items.remove(from);
        items.insert(to, moved);
        for (slot, w) in slots.into_iter().zip(items.into_iter()) {
            self.registry.workspaces[slot] = w;
        }
        self.save()?;
        Ok(true)
    }

    pub fn add_workspace(&mut self, ws: Workspace) -> Result<()> {
        self.registry.workspaces.push(ws);
        self.save()
    }

    pub fn update_workspace(&mut self, updated: Workspace) -> Result<()> {
        if let Some(slot) = self
            .registry
            .workspaces
            .iter_mut()
            .find(|w| w.id == updated.id)
        {
            *slot = updated;
        } else {
            self.registry.workspaces.push(updated);
        }
        self.save()
    }

    pub fn get_project(&self, id: Uuid) -> Option<&RootProject> {
        self.registry.projects.iter().find(|p| p.id == id)
    }

    pub fn get_workspace(&self, id: Uuid) -> Option<&Workspace> {
        self.registry.workspaces.iter().find(|w| w.id == id)
    }

    /// 从注册表移除根项目及其下工作区记录（不删除用户源码目录）
    pub fn remove_project(&mut self, project_id: Uuid) -> Result<()> {
        self.registry.projects.retain(|p| p.id != project_id);
        self.registry
            .workspaces
            .retain(|w| w.project_id != project_id);
        self.save()
    }

    /// 从注册表移除工作区记录
    pub fn remove_workspace_record(&mut self, workspace_id: Uuid) -> Result<()> {
        if self
            .registry
            .workspaces
            .iter()
            .any(|w| w.id == workspace_id && w.is_default_virtual())
        {
            bail!("内置「默认」虚拟空间禁止删除");
        }
        self.registry.workspaces.retain(|w| w.id != workspace_id);
        self.save()
    }

    /// 修改根项目展示名称（仅改配置，不改磁盘目录）
    pub fn rename_project(&mut self, project_id: Uuid, new_name: &str) -> Result<()> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            bail!("名称不能为空");
        }
        let proj = self
            .registry
            .projects
            .iter_mut()
            .find(|p| p.id == project_id)
            .context("未找到指定项目")?;
        proj.name = trimmed.to_string();
        self.save()
    }

    /// 修改工作区展示名称（仅改配置，不改磁盘目录或分支）
    pub fn rename_workspace(&mut self, workspace_id: Uuid, new_name: &str) -> Result<()> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            bail!("名称不能为空");
        }
        let ws = self
            .registry
            .workspaces
            .iter_mut()
            .find(|w| w.id == workspace_id)
            .context("未找到指定工作区")?;
        if ws.is_default_virtual() {
            bail!("内置「默认」虚拟空间禁止重命名");
        }
        ws.name = trimmed.to_string();
        self.save()
    }

    /// 修改工作区展示名称与固定系统提示词
    pub fn update_workspace_meta(
        &mut self,
        workspace_id: Uuid,
        new_name: &str,
        system_prompt: String,
    ) -> Result<()> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            bail!("名称不能为空");
        }
        let ws = self
            .registry
            .workspaces
            .iter_mut()
            .find(|w| w.id == workspace_id)
            .context("未找到指定工作区")?;
        if ws.is_default_virtual() {
            ws.name = DEFAULT_WORKSPACE_NAME.to_string();
        } else {
            ws.name = trimmed.to_string();
        }
        ws.system_prompt = system_prompt.trim().to_string();
        self.save()
    }

    /// 设置 Worktree 工作区选定的多子仓主仓名称
    pub fn set_worktree_primary_repo(
        &mut self,
        workspace_id: Uuid,
        primary_repo: Option<String>,
    ) -> Result<()> {
        let ws = self
            .registry
            .workspaces
            .iter_mut()
            .find(|w| w.id == workspace_id)
            .context("未找到指定工作区")?;
        if let crate::model::WorkspaceKind::Physical {
            worktree_spec: Some(spec),
            ..
        } = &mut ws.kind
        {
            spec.primary_repo = primary_repo
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            self.save()
        } else {
            bail!("当前工作区不是 Worktree 工作区")
        }
    }

    fn update_worktree_ref_repos_with(
        &mut self,
        workspace_id: Uuid,
        f: impl FnOnce(&mut Vec<String>, &[crate::model::MountedSubRepo]),
    ) -> Result<Vec<String>> {
        let ws = self
            .registry
            .workspaces
            .iter_mut()
            .find(|w| w.id == workspace_id)
            .context("未找到指定工作区")?;
        let WorkspaceKind::Physical {
            worktree_spec: Some(spec),
            ..
        } = &mut ws.kind
        else {
            bail!("当前工作区不是 Worktree 工作区")
        };
        let mut next = std::mem::take(&mut spec.ref_repos);
        f(&mut next, &spec.mounted_repos);
        spec.ref_repos = normalize_ref_repos(next, &spec.mounted_repos);
        let result = spec.ref_repos.clone();
        self.save()?;
        Ok(result)
    }

    /// 覆盖设置 Worktree 工作区的只读参考仓列表（自动 trim 去空、去重并过滤已挂载业务仓）
    pub fn set_worktree_ref_repos(
        &mut self,
        workspace_id: Uuid,
        ref_repos: Vec<String>,
    ) -> Result<Vec<String>> {
        self.update_worktree_ref_repos_with(workspace_id, |list, _| {
            *list = ref_repos;
        })
    }

    /// 向 Worktree 工作区追加一个只读参考仓（自动 trim 去空、去重并过滤已挂载业务仓）
    pub fn add_worktree_ref_repo(
        &mut self,
        workspace_id: Uuid,
        repo_name: &str,
    ) -> Result<Vec<String>> {
        self.update_worktree_ref_repos_with(workspace_id, |list, _| {
            list.push(repo_name.to_string());
        })
    }

    /// 从 Worktree 工作区移除指定只读参考仓
    pub fn remove_worktree_ref_repo(
        &mut self,
        workspace_id: Uuid,
        repo_name: &str,
    ) -> Result<Vec<String>> {
        let target = repo_name.trim();
        self.update_worktree_ref_repos_with(workspace_id, |list, _| {
            list.retain(|item| item.trim() != target);
        })
    }

    /// 更新根项目的协同与 OpenSpec 规范配置（SpecHub / 分支命名模板 / 提交模板）
    pub fn update_project_spec_settings(
        &mut self,
        project_id: Uuid,
        spec_hub: Option<SpecHubConfig>,
        branch_naming: BranchNamingConfig,
        commit_template: Option<String>,
    ) -> Result<()> {
        let existing_bases = self
            .get_project(project_id)
            .map(|p| p.repo_base_branches.clone())
            .unwrap_or_default();
        self.update_project_spec_settings_with_bases(
            project_id,
            spec_hub,
            branch_naming,
            commit_template,
            existing_bases,
        )
    }

    /// 更新根项目的协同与 OpenSpec 规范配置（含各仓默认基准分支覆盖）
    pub fn update_project_spec_settings_with_bases(
        &mut self,
        project_id: Uuid,
        spec_hub: Option<SpecHubConfig>,
        branch_naming: BranchNamingConfig,
        commit_template: Option<String>,
        repo_base_branches: HashMap<String, String>,
    ) -> Result<()> {
        let proj = self
            .registry
            .projects
            .iter_mut()
            .find(|p| p.id == project_id)
            .context("未找到指定项目")?;
        proj.spec_hub = spec_hub;
        proj.branch_naming = branch_naming;
        proj.commit_template = commit_template
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        proj.repo_base_branches = repo_base_branches
            .into_iter()
            .filter_map(|(k, v)| {
                let key = k.trim().to_string();
                let val = v.trim().to_string();
                (!key.is_empty() && !val.is_empty()).then_some((key, val))
            })
            .collect();
        self.save()
    }
}

fn read_and_hydrate_registry(
    home: &Path,
    registry_path: &Path,
) -> Result<(WorkspaceRegistry, bool, bool)> {
    let raw = fs::read_to_string(registry_path)
        .with_context(|| format!("读取注册表失败: {}", registry_path.display()))?;
    let mut registry = serde_json::from_str::<WorkspaceRegistry>(&raw)
        .with_context(|| format!("解析注册表 JSON 失败: {}", registry_path.display()))?;

    let mut cleaned = false;
    let strip_if_changed = |slot: &mut PathBuf, dirty: &mut bool| {
        let next = crate::strip_windows_verbatim_prefix(slot.clone());
        if next != *slot {
            *slot = next;
            *dirty = true;
        }
    };
    for p in &mut registry.projects {
        strip_if_changed(&mut p.root_path, &mut cleaned);
        for repo in &mut p.discovered_repos {
            strip_if_changed(&mut repo.abs_path, &mut cleaned);
        }
        if let Some(hub) = &mut p.spec_hub {
            strip_if_changed(&mut hub.path, &mut cleaned);
        }
        if crate::is_home_root(&p.root_path) && !p.discovered_repos.is_empty() {
            p.discovered_repos.clear();
            cleaned = true;
        }
    }

    let bases_path = home.join("worktree-bases.json");
    let bases_map: HashMap<String, HashMap<String, WorktreeBaseEntryCompat>> = if bases_path.exists()
    {
        fs::read_to_string(&bases_path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    } else {
        HashMap::new()
    };

    let mut has_any_base = false;
    for ws in &mut registry.workspaces {
        let ws_key = ws.id.to_string();
        if let WorkspaceKind::Physical {
            path,
            worktree_spec,
        } = &mut ws.kind
        {
            strip_if_changed(path, &mut cleaned);
            if let Some(spec) = worktree_spec {
                let repo_bases = bases_map.get(&ws_key);
                for repo in &mut spec.mounted_repos {
                    strip_if_changed(&mut repo.origin_repo_path, &mut cleaned);
                    strip_if_changed(&mut repo.worktree_path, &mut cleaned);
                    if repo.base_branch.is_none()
                        && let Some(entry) = repo_bases.and_then(|m| m.get(&repo.repo_name))
                    {
                        let (branch_opt, origin_opt) = entry.clone().into_branch_and_origin();
                        if let Some(branch) = branch_opt {
                            repo.base_branch = Some(branch);
                            repo.base_origin = origin_opt;
                            cleaned = true;
                        }
                    }
                    if repo.base_branch.is_some() {
                        has_any_base = true;
                    }
                }
            }
        }
    }
    Ok((registry, cleaned, has_any_base))
}

fn normalize_ref_repos(
    raw: Vec<String>,
    mounted_repos: &[crate::model::MountedSubRepo],
) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        if mounted_repos
            .iter()
            .any(|r| !r.is_spec_hub && r.repo_name == trimmed)
        {
            continue;
        }
        if seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MountedSubRepo, WorktreeSpec};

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

    #[test]
    fn worktree_ref_repos_set_add_remove_normalizes_and_persists() {
        let tmp = TempDirGuard::new("arbiter-store-ref-repos");
        let mut store = ProjectStore::load_from_home(&tmp.0).expect("load store");
        let project_id = Uuid::new_v4();
        let ws_id = Uuid::new_v4();
        store.registry.projects.push(RootProject {
            id: project_id,
            name: "demo".to_string(),
            root_path: tmp.0.join("proj"),
            discovered_repos: Vec::new(),
            repo_base_branches: HashMap::new(),
            spec_hub: None,
            branch_naming: BranchNamingConfig::default(),
            commit_template: None,
        });
        store
            .add_workspace(Workspace {
                id: ws_id,
                project_id,
                name: "wt-1".to_string(),
                kind: WorkspaceKind::Physical {
                    path: tmp.0.join("proj/.worktrees/wt-1"),
                    worktree_spec: Some(WorktreeSpec {
                        branch_name: "feat/demo".to_string(),
                        change_slug: Some("demo".to_string()),
                        change_id: None,
                        primary_repo: Some("svc-a".to_string()),
                        ref_repos: Vec::new(),
                        mounted_repos: vec![
                            MountedSubRepo {
                                repo_name: "svc-a".to_string(),
                                origin_repo_path: tmp.0.join("proj/svc-a"),
                                worktree_path: tmp.0.join("proj/.worktrees/wt-1/svc-a"),
                                branch: "feat/demo".to_string(),
                                is_spec_hub: false,
                                spec_change_slug: None,
                                base_branch: None,
                                base_origin: None,
                            },
                            MountedSubRepo {
                                repo_name: "spec-hub".to_string(),
                                origin_repo_path: tmp.0.join("proj/spec-hub"),
                                worktree_path: tmp.0.join("proj/.worktrees/wt-1/spec-hub"),
                                branch: "feat/demo".to_string(),
                                is_spec_hub: true,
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
            })
            .expect("add workspace");

        let set_res = store
            .set_worktree_ref_repos(
                ws_id,
                vec![
                    "  ".to_string(),
                    "svc-a".to_string(),
                    " svc-b ".to_string(),
                    "svc-b".to_string(),
                    "svc-c".to_string(),
                ],
            )
            .expect("set ref repos");
        assert_eq!(set_res, vec!["svc-b".to_string(), "svc-c".to_string()]);

        let add_res = store
            .add_worktree_ref_repo(ws_id, " svc-d ")
            .expect("add ref repo");
        assert_eq!(
            add_res,
            vec![
                "svc-b".to_string(),
                "svc-c".to_string(),
                "svc-d".to_string()
            ]
        );

        let add_mounted_res = store
            .add_worktree_ref_repo(ws_id, "svc-a")
            .expect("add mounted biz repo should filter");
        assert_eq!(add_mounted_res, add_res);

        let rem_res = store
            .remove_worktree_ref_repo(ws_id, " svc-c ")
            .expect("remove ref repo");
        assert_eq!(rem_res, vec!["svc-b".to_string(), "svc-d".to_string()]);

        let reloaded = ProjectStore::load_from_home(&tmp.0).expect("reload store");
        let ws = reloaded.get_workspace(ws_id).expect("workspace exists");
        assert_eq!(
            ws.worktree_spec().unwrap().ref_repos,
            vec!["svc-b".to_string(), "svc-d".to_string()]
        );
    }
}
