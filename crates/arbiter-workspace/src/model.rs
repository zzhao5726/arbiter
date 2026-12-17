use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub type ProjectId = Uuid;
pub type WorkspaceId = Uuid;

pub const DEFAULT_WORKSPACE_NAME: &str = "默认";

/// 需求总仓 (SpecHub) 协同模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecHubMode {
    /// 拉分支提 PR：将 SpecHub 一并挂载进需求 Worktree，按模板切分支
    #[default]
    BranchPr,
    /// 直连主干目录：需求 Worktree 直接读写该目录下的 openspec/changes/<slug>
    MainDirect,
}

impl SpecHubMode {
    pub fn label(&self) -> &'static str {
        match self {
            SpecHubMode::BranchPr => "拉分支提 PR",
            SpecHubMode::MainDirect => "直连主干目录",
        }
    }
}

/// 项目级需求总仓配置（可选）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpecHubConfig {
    pub path: PathBuf,
    #[serde(default)]
    pub repo_name: Option<String>,
    #[serde(default)]
    pub mode: SpecHubMode,
}

fn default_branch_tpl() -> String {
    "{slug}".to_string()
}

/// 项目级分支命名模板（默认全部使用 {slug}，按需配置 {change_id} / {repo}）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BranchNamingConfig {
    #[serde(default = "default_branch_tpl")]
    pub spec_hub_template: String,
    #[serde(default = "default_branch_tpl")]
    pub code_repo_template: String,
    #[serde(default)]
    pub repo_overrides: HashMap<String, String>,
}

impl Default for BranchNamingConfig {
    fn default() -> Self {
        Self {
            spec_hub_template: default_branch_tpl(),
            code_repo_template: default_branch_tpl(),
            repo_overrides: HashMap::new(),
        }
    }
}

impl BranchNamingConfig {
    pub fn needs_change_id(&self) -> bool {
        self.spec_hub_template.contains("{change_id}")
            || self.code_repo_template.contains("{change_id}")
            || self
                .repo_overrides
                .values()
                .any(|v| v.contains("{change_id}"))
    }

    /// 按模板解析指定仓库分支名；若 change_id 为空则清理多余分隔符并兜底回退 slug
    pub fn resolve_branch_name(
        &self,
        slug: &str,
        change_id: Option<&str>,
        repo_name: &str,
        is_spec_hub: bool,
    ) -> String {
        let clean_slug = slug.trim();
        let clean_cid = change_id.map(str::trim).unwrap_or("");
        let tpl = self
            .repo_overrides
            .get(repo_name)
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(if is_spec_hub {
                self.spec_hub_template.as_str()
            } else {
                self.code_repo_template.as_str()
            });
        let raw_tpl = if tpl.trim().is_empty() { "{slug}" } else { tpl };
        let replaced = raw_tpl
            .replace("{slug}", clean_slug)
            .replace("{change_id}", clean_cid)
            .replace("{repo}", repo_name.trim());

        let mut cleaned = replaced;
        if clean_cid.is_empty() {
            for sep in ["--", "__", "//"] {
                while cleaned.contains(sep) {
                    cleaned = cleaned.replace(sep, &sep[..1]);
                }
            }
            cleaned = cleaned
                .trim_matches(|c| matches!(c, '-' | '_' | '/'))
                .to_string();
        }
        let final_name = cleaned.trim().to_string();
        if final_name.is_empty() {
            clean_slug.to_string()
        } else {
            final_name
        }
    }
}

/// 第一层：根项目（与 PC 本地物理根目录强绑定）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RootProject {
    pub id: ProjectId,
    pub name: String,
    pub root_path: PathBuf,
    /// 自动扫描发现的所有子 Git 仓库
    pub discovered_repos: Vec<RepoMeta>,
    /// 单仓基准分支覆盖配置（key 为相对路径或仓库名）
    #[serde(default)]
    pub repo_base_branches: HashMap<String, String>,
    /// 可选需求总仓 (SpecHub) 配置
    #[serde(default)]
    pub spec_hub: Option<SpecHubConfig>,
    /// 项目级分支命名模板配置
    #[serde(default)]
    pub branch_naming: BranchNamingConfig,
    /// 可选提交信息模板
    #[serde(default)]
    pub commit_template: Option<String>,
}

/// 被发现的单个 Git 仓库元信息
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoMeta {
    pub name: String,
    pub rel_path: PathBuf,
    pub abs_path: PathBuf,
    pub default_branch: String,
}

/// 第二层：工作区（仅存在真实路径与虚拟路径两种类型）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: WorkspaceId,
    pub project_id: ProjectId,
    pub name: String,
    pub kind: WorkspaceKind,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub system_prompt: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkspaceKind {
    /// 真实路径（普通物理目录，或位于 <root>/.worktrees/<name> 的多子仓 Worktree 容器）
    Physical {
        path: PathBuf,
        #[serde(default)]
        worktree_spec: Option<WorktreeSpec>,
    },
    /// 虚拟路径（纯带名字的协同终端会话分组，复用第一层 RootProject 的物理根路径）
    Virtual,
}

/// 多子仓 Worktree 容器规格
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeSpec {
    pub branch_name: String,
    #[serde(default)]
    pub change_slug: Option<String>,
    #[serde(default)]
    pub change_id: Option<String>,
    #[serde(default)]
    pub primary_repo: Option<String>,
    #[serde(default)]
    pub ref_repos: Vec<String>,
    #[serde(default)]
    pub mounted_repos: Vec<MountedSubRepo>,
}

impl WorktreeSpec {
    /// 返回所有非 SpecHub 的业务子仓列表
    pub fn business_repos(&self) -> Vec<&MountedSubRepo> {
        self.mounted_repos
            .iter()
            .filter(|r| !r.is_spec_hub)
            .collect()
    }

    /// 解析当前 Worktree 选定的主仓名称（优先命中仍在业务子仓内的显式配置，否则回退首个业务子仓）
    pub fn resolved_primary_repo(&self) -> Option<String> {
        let biz = self.business_repos();
        if let Some(explicit) = self
            .primary_repo
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && biz.iter().any(|r| r.repo_name == explicit)
        {
            return Some(explicit.to_string());
        }
        biz.first().map(|r| r.repo_name.clone())
    }
}

/// Worktree 基准分支的来源类型（区分远端追踪引用与纯本地分支）
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BaseRefOrigin {
    Remote { remote: String },
    Local,
}

/// 解析后的 Worktree 建树基准与归档持久化元信息
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedWorktreeBase {
    pub git_ref: String,
    pub short_branch: Option<String>,
    pub origin: Option<BaseRefOrigin>,
}

/// Worktree 容器中已挂载的单个子仓库
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountedSubRepo {
    pub repo_name: String,
    pub origin_repo_path: PathBuf,
    pub worktree_path: PathBuf,
    pub branch: String,
    #[serde(default)]
    pub is_spec_hub: bool,
    #[serde(default)]
    pub spec_change_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_origin: Option<BaseRefOrigin>,
}

impl MountedSubRepo {
    /// 将记录的基准分支与来源解析为可用于 Git 的引用表达式
    pub fn resolved_base_git_ref(&self) -> Option<String> {
        let branch = self
            .base_branch
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        Some(match &self.base_origin {
            Some(BaseRefOrigin::Remote { remote }) => {
                format!("refs/remotes/{remote}/{branch}")
            }
            Some(BaseRefOrigin::Local) => format!("refs/heads/{branch}"),
            None => branch.to_string(),
        })
    }
}

/// 持久化注册表
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkspaceRegistry {
    #[serde(default)]
    pub projects: Vec<RootProject>,
    #[serde(default)]
    pub workspaces: Vec<Workspace>,
}

impl RootProject {
    /// 查找仓库的最终基准分支（先看显式覆盖配置，再回退探测默认分支）
    pub fn resolve_base_branch(&self, repo: &RepoMeta) -> String {
        let rel_key = repo.rel_path.to_string_lossy();
        if let Some(branch) = self.repo_base_branches.get(rel_key.as_ref()) {
            return branch.clone();
        }
        if let Some(branch) = self.repo_base_branches.get(&repo.name) {
            return branch.clone();
        }
        repo.default_branch.clone()
    }

    /// 按名称或相对路径定位子仓库
    pub fn find_repo(&self, query: &str) -> Option<&RepoMeta> {
        let trimmed = query.trim().trim_end_matches('/');
        self.discovered_repos
            .iter()
            .find(|r| r.rel_path.to_string_lossy() == trimmed || r.name == trimmed)
    }
}

impl Workspace {
    /// 工作区目录，供文件树、Git 扫描和终端默认启动路径使用。
    pub fn effective_dir<'a>(&'a self, project: &'a RootProject) -> &'a Path {
        match &self.kind {
            WorkspaceKind::Physical { path, .. } => path.as_path(),
            WorkspaceKind::Virtual => project.root_path.as_path(),
        }
    }

    pub fn is_default_virtual(&self) -> bool {
        self.is_default && matches!(self.kind, WorkspaceKind::Virtual)
    }

    pub fn is_worktree(&self) -> bool {
        matches!(
            &self.kind,
            WorkspaceKind::Physical {
                worktree_spec: Some(_),
                ..
            }
        )
    }

    pub fn worktree_spec(&self) -> Option<&WorktreeSpec> {
        match &self.kind {
            WorkspaceKind::Physical { worktree_spec, .. } => worktree_spec.as_ref(),
            WorkspaceKind::Virtual => None,
        }
    }

    pub fn worktree_spec_mut(&mut self) -> Option<&mut WorktreeSpec> {
        match &mut self.kind {
            WorkspaceKind::Physical { worktree_spec, .. } => worktree_spec.as_mut(),
            WorkspaceKind::Virtual => None,
        }
    }
}
