//! 宿主机外部 CLI 读取者探测、`effective_readers(P)` 计算与共享/条件回退路径
//! 全生命周期重判（design.md §4.4.1）。
//!
//! 核心约束：
//! - 明确忽略 `provider.enabled` 开关，只按宿主机实际已安装外部 CLI / 配置目录判定；
//! - 仅 `effective_readers(P, proj_dir, installed) ⊆ targets(R)` 时允许写入共享或条件回退路径；
//! - 不再全覆盖时立即从 `P` 撤出，分流真独享路径或触发 `SharedTargetScopeConflict`
//!   按 `agent_id` 会话隔离。

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use arbiter_workspace::env_probe::{collect_search_paths, resolve_executable_in_paths};

use crate::layout::{physical_path, user_home};

/// 路径模式：`<proj>`（项目根）/ `~`（用户主目录）/ 绝对字面量
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathPattern {
    Project(String),
    Home(String),
    Absolute(String),
    /// 资源目录及其物理子路径（如 Skills、规则目录和插件 Hook 目录）。
    Tree(Box<PathPattern>),
}

impl PathPattern {
    pub fn project(rel: impl Into<String>) -> Self {
        Self::Project(rel.into())
    }

    pub fn home(rel: impl Into<String>) -> Self {
        Self::Home(rel.into())
    }

    pub fn tree(self) -> Self {
        Self::Tree(Box::new(self))
    }

    pub fn resolve(&self, ctx: &PathCtx) -> PathBuf {
        match self {
            Self::Project(rel) => ctx.proj_dir.join(rel),
            Self::Home(rel) => ctx.home.join(rel),
            Self::Absolute(p) => PathBuf::from(p),
            Self::Tree(root) => root.resolve(ctx),
        }
    }
}

/// 条件回退触发条件
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FallbackCondition {
    /// 模式路径不存在时回退读取生效（如 OpenCode：无 `<proj>/AGENTS.md` 时回退读 `CLAUDE.md`）
    NotExists(PathPattern),
}

/// 单个 Agent 的读取路径声明
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentReadSpec {
    pub agent_id: String,
    /// 无条件自动读取路径
    pub auto_read_paths: Vec<PathPattern>,
    /// 条件回退读取规则 `(条件, 回退路径)`
    pub conditional_fallback_read_paths: Vec<(FallbackCondition, PathPattern)>,
    /// 真独享写入候选路径（仅该 Agent 实际读取时可作迁出落点）
    pub exclusive_write_paths: Vec<PathPattern>,
}

/// 读取判定上下文：项目根 + 用户主目录
#[derive(Clone, Debug)]
pub struct PathCtx {
    pub proj_dir: PathBuf,
    pub home: PathBuf,
}

impl PathCtx {
    pub fn new(proj_dir: impl Into<PathBuf>) -> Self {
        Self {
            proj_dir: proj_dir.into(),
            home: user_home(),
        }
    }

    pub fn with_home(proj_dir: impl Into<PathBuf>, home: impl Into<PathBuf>) -> Self {
        Self {
            proj_dir: proj_dir.into(),
            home: home.into(),
        }
    }
}

/// 内置 Agent 的规则、Skills、MCP、Hooks 读取路径声明（design.md §4.4.1）。
pub fn builtin_agent_read_specs() -> Vec<AgentReadSpec> {
    crate::agents::read_specs()
}

/// 宿主机已安装/受检外部 CLI 构建的读取者集合（**明确忽略 `provider.enabled`**）
#[derive(Clone, Debug, Default)]
pub struct HostInstalledOrDetectedReaders {
    specs: BTreeMap<String, AgentReadSpec>,
}

impl HostInstalledOrDetectedReaders {
    /// 按显式给定的已安装 CLI 集合构建（调用方已自行探测或注入）
    pub fn from_installed_ids<I, S>(ids: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let installed: BTreeSet<String> = ids.into_iter().map(Into::into).collect();
        Self {
            specs: builtin_agent_read_specs()
                .into_iter()
                .filter(|spec| installed.contains(&spec.agent_id))
                .map(|spec| (spec.agent_id.clone(), spec))
                .collect(),
        }
    }

    /// 探测宿主机：PATH 中的 CLI 二进制或对应配置目录任一存在即视为已安装
    /// （不读取、不依赖 Arbiter 内 `provider.enabled` 开关）
    pub fn detect() -> Self {
        Self::detect_at(&user_home())
    }

    pub fn detect_at(home: &Path) -> Self {
        let search_paths = collect_search_paths();
        let xdg = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute());
        Self {
            specs: builtin_agent_read_specs()
                .into_iter()
                .filter_map(|spec| {
                    let id = spec.agent_id.as_str();
                    let detected = resolve_executable_in_paths(id, &search_paths).is_some()
                        || match id {
                            "agy" => [
                                crate::agents::AGY_CLI_CONFIG,
                                crate::agents::AGY_IDE_CONFIG,
                                ".gemini/antigravity-cli",
                            ]
                            .iter()
                            .any(|dir| home.join(dir).is_dir()),
                            _ => (id == "cursor-agent"
                                && resolve_executable_in_paths("agent", &search_paths).is_some())
                                || (id == "opencode"
                                    && xdg.as_ref().is_some_and(|path| path.join("opencode").is_dir()))
                                || (id == "claude" && home.join(".claude.json").is_file())
                                || (id == "hermes"
                                    && crate::agents::resolve_hermes_home_dir(home).is_dir())
                                || (id != "hermes"
                                    && crate::agents::config_dir(id)
                                        .is_some_and(|dir| home.join(dir).is_dir())),
                        };
                    detected.then(|| (spec.agent_id.clone(), spec))
                })
                .collect(),
        }
    }

    pub fn insert(&mut self, spec: AgentReadSpec) {
        self.specs.insert(spec.agent_id.clone(), spec);
    }

    pub fn get(&self, agent_id: &str) -> Option<&AgentReadSpec> {
        self.specs.get(agent_id)
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.specs.keys().map(String::as_str)
    }

    pub fn is_empty(&self) -> bool {
        self.specs.is_empty()
    }
}

/// 在 `PATH` 中解析可执行文件
pub(crate) fn resolve_executable(name: &str) -> Option<PathBuf> {
    let path_env = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_env) {
        let candidate = dir.join(name);
        if is_executable(&candidate) {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            for ext in ["exe", "cmd", "bat", "com"] {
                let with_ext = candidate.with_extension(ext);
                if with_ext.is_file() {
                    return Some(with_ext);
                }
            }
        }
    }
    None
}

pub(crate) fn is_executable(path: &Path) -> bool {
    path.metadata().is_ok_and(|metadata| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        metadata.is_file()
    })
}

/// `effective_readers(P, proj_dir, installed_clis)`：
/// 实际读取规范化物理路径 `P` 的外部读取者集合（含激活的条件回退）。
pub fn effective_readers(
    p: &Path,
    ctx: &PathCtx,
    installed: &HostInstalledOrDetectedReaders,
) -> io::Result<BTreeSet<String>> {
    Ok(ReadScope::capture(ctx, installed)?.readers(&physical_path(p)?, &BTreeMap::new()))
}

/// 单次对账的物理读取图。规划时可额外假定某些条件源已被本次撤出删除。
#[derive(PartialEq, Eq)]
pub(crate) struct ReadScope {
    auto: BTreeMap<PathBuf, BTreeSet<String>>,
    trees: BTreeMap<PathBuf, BTreeSet<String>>,
    pub(crate) fallback: Vec<(String, PathBuf, PathBuf)>, // agent, 条件源, 回退目标
    pub(crate) missing: BTreeSet<PathBuf>,
}

impl ReadScope {
    pub(crate) fn capture(
        ctx: &PathCtx,
        installed: &HostInstalledOrDetectedReaders,
    ) -> io::Result<Self> {
        let mut scope = Self {
            auto: BTreeMap::new(),
            trees: BTreeMap::new(),
            fallback: Vec::new(),
            missing: BTreeSet::new(),
        };
        for (id, spec) in &installed.specs {
            for pattern in &spec.auto_read_paths {
                let reads = if matches!(pattern, PathPattern::Tree(_)) {
                    &mut scope.trees
                } else {
                    &mut scope.auto
                };
                reads
                    .entry(physical_path(&pattern.resolve(ctx))?)
                    .or_default()
                    .insert(id.clone());
            }
            for (FallbackCondition::NotExists(source), target) in
                &spec.conditional_fallback_read_paths
            {
                let source = physical_path(&source.resolve(ctx))?;
                if !source.try_exists()? {
                    scope.missing.insert(source.clone());
                }
                scope
                    .fallback
                    .push((id.clone(), source, physical_path(&target.resolve(ctx))?));
            }
        }
        Ok(scope)
    }

    pub(crate) fn readers(
        &self,
        path: &Path,
        projected_exists: &BTreeMap<PathBuf, bool>,
    ) -> BTreeSet<String> {
        let mut readers = self.auto.get(path).cloned().unwrap_or_default();
        for ancestor in path.ancestors() {
            if let Some(ids) = self.trees.get(ancestor) {
                readers.extend(ids.iter().cloned());
            }
        }
        for (id, source, target) in &self.fallback {
            if target == path
                && !projected_exists
                    .get(source)
                    .copied()
                    .unwrap_or_else(|| !self.missing.contains(source))
            {
                readers.insert(id.clone());
            }
        }
        readers
    }
}

/// 共享/条件回退路径写入被阻断时的冲突与三选一处置
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedTargetScopeConflict {
    pub target_path: PathBuf,
    /// `P` 的全部实际读取者
    pub effective_readers: BTreeSet<String>,
    /// 当前规则 `R` 的勾选目标集合 `targets(R)`
    pub targets: BTreeSet<String>,
    /// 未被 `targets(R)` 覆盖的实际读取者（阻断原因）
    pub missing_readers: BTreeSet<String>,
    /// 用户显式决策；`None` 表示待 UI/CLI 暴露三选一
    pub resolution: Option<ConflictResolution>,
}

/// 非全覆盖时的三选一处置（design.md §4.4.1 第 4 点）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictResolution {
    /// 推荐：不写共享/回退文件，仅按 `agent_id` 会话隔离注入
    IsolateViaSessionInject,
    /// 用户显式确认升级为覆盖全体 `effective_readers(P)` 后再写入
    PromoteToShared,
    /// 跳过
    Skip,
}

impl SharedTargetScopeConflict {
    /// 推荐处置：按 `agent_id` 会话隔离注入
    pub fn recommended_resolution(&self) -> ConflictResolution {
        ConflictResolution::IsolateViaSessionInject
    }

    /// 显式确认后将返回值写回该条目的目标集，并重新对账；本次预检不授予直写权。
    pub fn promoted_targets(&self) -> BTreeSet<String> {
        self.targets
            .union(&self.effective_readers)
            .cloned()
            .collect()
    }
}

/// 写前预检结论
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WritePrecheck {
    /// 真独享路径：`effective_readers(P) == {reader}`
    Exclusive { reader: String },
    /// 共享/回退路径且 `effective_readers(P) ⊆ targets(R)`，允许写入
    Shared,
    /// 非全覆盖：阻断直写，暴露三选一
    Denied(SharedTargetScopeConflict),
}

/// 写前预检：仅真独享或全覆盖时允许写入 `P`
pub fn precheck_write(
    p: &Path,
    ctx: &PathCtx,
    installed: &HostInstalledOrDetectedReaders,
    targets: &BTreeSet<String>,
) -> io::Result<WritePrecheck> {
    let normalized = physical_path(p)?;
    let readers = ReadScope::capture(ctx, installed)?.readers(&normalized, &BTreeMap::new());
    Ok(check_readers(normalized, readers, targets))
}

pub(crate) fn check_readers(
    normalized: PathBuf,
    readers: BTreeSet<String>,
    targets: &BTreeSet<String>,
) -> WritePrecheck {
    if !readers.is_subset(targets) {
        return WritePrecheck::Denied(SharedTargetScopeConflict {
            target_path: normalized,
            missing_readers: readers.difference(targets).cloned().collect(),
            effective_readers: readers,
            targets: targets.clone(),
            resolution: None,
        });
    }
    match readers.iter().next() {
        Some(reader) if readers.len() == 1 => WritePrecheck::Exclusive {
            reader: reader.clone(),
        },
        _ => WritePrecheck::Shared,
    }
}
