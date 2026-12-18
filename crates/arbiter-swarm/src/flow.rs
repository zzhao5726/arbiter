use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use arbiter_plugin::{OpenSpecTaskItem, normalize_task_text};
use arbiter_workspace::MountedSubRepo;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::protocol::SwarmTaskStatus;

/// 工作区编排模式：三档平滑演进
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowMode {
    #[default]
    Scratch,
    Quick,
    SpecDriven,
}

impl FlowMode {
    pub fn label(&self) -> &'static str {
        match self {
            FlowMode::Scratch => "临时任务",
            FlowMode::Quick => "轻量变更",
            FlowMode::SpecDriven => "完整规范",
        }
    }
}

/// 4 能力阶段槽位（规划 / 审查 / 开发 / 冲突合并，兼容归并旧 7 槽位）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageSlot {
    Planning,
    Review,
    Implement,
    Merge,
}

impl StageSlot {
    pub const ALL: [StageSlot; 4] = [Self::Planning, Self::Review, Self::Implement, Self::Merge];

    pub fn as_tag(self) -> &'static str {
        match self {
            StageSlot::Planning => "planning",
            StageSlot::Review => "review",
            StageSlot::Implement => "implement",
            StageSlot::Merge => "merge",
        }
    }

    pub fn from_tag(tag: &str) -> Option<Self> {
        let tag = tag.trim().to_ascii_lowercase();
        if tag.is_empty() {
            return None;
        }
        // 需求/规划/缺陷归因历史标签统一归属 Planning
        if tag == "requirement"
            || tag.starts_with("requirement:")
            || tag == "proposal"
            || tag == "planning"
            || tag.starts_with("planning:")
            || tag == "bug_triage"
            || tag.starts_with("bug_triage:")
        {
            return Some(Self::Planning);
        }
        // 挑刺审查与代码审查（含 review 粗粒度槽位）历史标签统一归属 Review
        if tag == "critic"
            || tag.starts_with("critic:")
            || tag == "code_review"
            || tag.starts_with("code_review:")
            || tag == "review"
            || tag.starts_with("review:")
        {
            return Some(Self::Review);
        }
        if tag == "implement" || tag.starts_with("implement:") {
            return Some(Self::Implement);
        }
        if tag == "merge" || tag.starts_with("merge:") {
            return Some(Self::Merge);
        }
        None
    }

    pub fn label(self) -> &'static str {
        match self {
            StageSlot::Planning => "规划",
            StageSlot::Review => "审查",
            StageSlot::Implement => "开发",
            StageSlot::Merge => "冲突合并",
        }
    }
}

/// 阶段会话复用策略
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageSessionPolicy {
    #[default]
    NewSession,
    ReusePhase,
}

/// 单个能力槽位的 Agent 路由配置
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct StageRouteSlot {
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub session_policy: StageSessionPolicy,
}

/// 历史 4 个细分路由键的原始值与存在性（用于未主动编辑时写盘原样保留）
#[derive(Debug, Clone, Default)]
struct LegacyRouteMirrors {
    requirement: RawRouteSlot,
    bug_triage: RawRouteSlot,
    critic: RawRouteSlot,
    code_review: RawRouteSlot,
}

/// 4 能力槽位完整路由表（自定义反序列化兼容 4 键新格式、7 键旧格式与 3 键更早格式；
/// 显式 `null` 保留为空路由；写盘时保留未主动编辑的历史镜像键）
#[derive(Debug, Clone, Default)]
pub struct StageAgentRoutes {
    pub planning: StageRouteSlot,
    pub review: StageRouteSlot,
    pub implement: StageRouteSlot,
    pub merge: StageRouteSlot,
    // 自定义 Serialize/Deserialize 已忽略以下字段的输入输出。
    legacy_mirrors: LegacyRouteMirrors,
    planning_edited: bool,
    review_edited: bool,
}

impl PartialEq for StageAgentRoutes {
    fn eq(&self, other: &Self) -> bool {
        self.planning == other.planning
            && self.review == other.review
            && self.implement == other.implement
            && self.merge == other.merge
    }
}

impl Eq for StageAgentRoutes {}

#[derive(Debug, Clone)]
enum RawRouteSlot {
    Missing,
    Null,
    Value(StageRouteSlot),
}

impl Default for RawRouteSlot {
    fn default() -> Self {
        Self::Missing
    }
}

impl<'de> Deserialize<'de> for RawRouteSlot {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        if value.is_null() {
            Ok(Self::Null)
        } else {
            serde_json::from_value::<StageRouteSlot>(value)
                .map(Self::Value)
                .map_err(serde::de::Error::custom)
        }
    }
}

/// 按优先级从历史键中选取首个已配置（非默认空对象、非显式 null / 缺键）的槽位
fn pick_configured_legacy_slot(raws: &[&RawRouteSlot]) -> StageRouteSlot {
    let default = StageRouteSlot::default();
    for raw in raws {
        if let RawRouteSlot::Value(value) = raw
            && *value != default
        {
            return value.clone();
        }
    }
    default
}

impl<'de> Deserialize<'de> for StageAgentRoutes {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct RawStageAgentRoutes {
            #[serde(default)]
            requirement: RawRouteSlot,
            #[serde(default)]
            planning: RawRouteSlot,
            #[serde(default)]
            critic: RawRouteSlot,
            #[serde(default)]
            implement: RawRouteSlot,
            #[serde(default)]
            code_review: RawRouteSlot,
            #[serde(default)]
            bug_triage: RawRouteSlot,
            #[serde(default)]
            review: RawRouteSlot,
            #[serde(default)]
            merge: RawRouteSlot,
        }

        let raw = RawStageAgentRoutes::deserialize(deserializer)?;
        let is_new_format = !matches!(raw.review, RawRouteSlot::Missing);
        let legacy_mirrors = LegacyRouteMirrors {
            requirement: raw.requirement.clone(),
            bug_triage: raw.bug_triage.clone(),
            critic: raw.critic.clone(),
            code_review: raw.code_review.clone(),
        };

        let planning = if is_new_format {
            match &raw.planning {
                RawRouteSlot::Value(slot) => slot.clone(),
                RawRouteSlot::Null => StageRouteSlot::default(),
                RawRouteSlot::Missing => {
                    pick_configured_legacy_slot(&[&raw.requirement, &raw.bug_triage])
                }
            }
        } else {
            // 纯旧格式：有效 planning 优先；缺失或未配置空对象 {}（非显式 null）按优先级回退
            match &raw.planning {
                RawRouteSlot::Value(slot) if *slot != StageRouteSlot::default() => slot.clone(),
                RawRouteSlot::Null => StageRouteSlot::default(),
                RawRouteSlot::Value(_) | RawRouteSlot::Missing => {
                    pick_configured_legacy_slot(&[&raw.requirement, &raw.bug_triage])
                }
            }
        };

        let review = match &raw.review {
            RawRouteSlot::Value(slot) => slot.clone(),
            RawRouteSlot::Null => StageRouteSlot::default(),
            RawRouteSlot::Missing => pick_configured_legacy_slot(&[&raw.code_review, &raw.critic]),
        };

        let implement = match &raw.implement {
            RawRouteSlot::Value(slot) => slot.clone(),
            RawRouteSlot::Null | RawRouteSlot::Missing => StageRouteSlot::default(),
        };
        let merge = match &raw.merge {
            RawRouteSlot::Value(slot) => slot.clone(),
            RawRouteSlot::Null | RawRouteSlot::Missing => StageRouteSlot::default(),
        };

        Ok(Self {
            planning,
            review,
            implement,
            merge,
            legacy_mirrors,
            planning_edited: false,
            review_edited: false,
        })
    }
}

impl Serialize for StageAgentRoutes {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("planning", &self.planning)?;
        map.serialize_entry("review", &self.review)?;
        map.serialize_entry("implement", &self.implement)?;
        map.serialize_entry("merge", &self.merge)?;
        // 4 规范键 + 历史镜像键：主动编辑时同步镜像；未编辑时原样保留历史分槽值，
        // 缺失镜像键（全新或仅 4 键配置）自动补写兼容镜像值以供旧版回滚。
        let mirrors = [
            (
                "requirement",
                &self.legacy_mirrors.requirement,
                &self.planning,
                self.planning_edited,
            ),
            (
                "bug_triage",
                &self.legacy_mirrors.bug_triage,
                &self.planning,
                self.planning_edited,
            ),
            (
                "critic",
                &self.legacy_mirrors.critic,
                &self.review,
                self.review_edited,
            ),
            (
                "code_review",
                &self.legacy_mirrors.code_review,
                &self.review,
                self.review_edited,
            ),
        ];
        for (key, mirror, canonical, edited) in mirrors {
            if edited {
                map.serialize_entry(key, canonical)?;
                continue;
            }
            match mirror {
                RawRouteSlot::Value(value) => map.serialize_entry(key, value)?,
                RawRouteSlot::Null => {
                    map.serialize_entry(key, &Option::<StageRouteSlot>::None)?;
                }
                RawRouteSlot::Missing => map.serialize_entry(key, canonical)?,
            }
        }
        map.end()
    }
}

impl StageAgentRoutes {
    pub fn slot(&self, slot: StageSlot) -> &StageRouteSlot {
        match slot {
            StageSlot::Planning => &self.planning,
            StageSlot::Review => &self.review,
            StageSlot::Implement => &self.implement,
            StageSlot::Merge => &self.merge,
        }
    }

    /// 取得指定槽位的可变引用，并记录主动编辑标记（planning/review 写盘时同步历史镜像键）
    pub fn slot_mut(&mut self, slot: StageSlot) -> &mut StageRouteSlot {
        match slot {
            StageSlot::Planning => {
                self.planning_edited = true;
                &mut self.planning
            }
            StageSlot::Review => {
                self.review_edited = true;
                &mut self.review
            }
            StageSlot::Implement => &mut self.implement,
            StageSlot::Merge => &mut self.merge,
        }
    }

    /// 仅 4 个规范槽位的展示视图（用于状态摘要输出，不含历史镜像键）
    pub fn to_canonical_json(&self) -> serde_json::Value {
        serde_json::json!({
            "planning": self.planning,
            "review": self.review,
            "implement": self.implement,
            "merge": self.merge,
        })
    }

    /// 设置指定槽位并记录主动编辑标记（用于 planning/review 写盘时同步历史镜像键）
    pub fn set_slot(&mut self, slot: StageSlot, value: StageRouteSlot) {
        match slot {
            StageSlot::Planning => {
                self.planning = value;
                self.planning_edited = true;
            }
            StageSlot::Review => {
                self.review = value;
                self.review_edited = true;
            }
            StageSlot::Implement => self.implement = value,
            StageSlot::Merge => self.merge = value,
        }
    }

    pub fn is_all_default(&self) -> bool {
        *self == Self::default()
    }
}

/// 返回全局阶段路由配置文件路径（`~/.arbiter/stage_agent_routes.json`）
pub fn stage_agent_routes_path(arbiter_home: &Path) -> PathBuf {
    arbiter_home.join("stage_agent_routes.json")
}

/// 读取全局默认阶段路由配置（文件缺失、损坏或字段缺省时返回全默认 `StageAgentRoutes`）
pub fn load_global_stage_agent_routes(arbiter_home: &Path) -> StageAgentRoutes {
    let path = stage_agent_routes_path(arbiter_home);
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// 写入全局默认阶段路由配置（自动创建父目录）
pub fn save_global_stage_agent_routes(
    arbiter_home: &Path,
    routes: &StageAgentRoutes,
) -> anyhow::Result<()> {
    let path = stage_agent_routes_path(arbiter_home);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(routes)?;
    std::fs::write(path, json)?;
    Ok(())
}

fn default_revision() -> u32 {
    1
}

fn default_max_auto_review_rounds() -> u32 {
    2
}

/// 挑刺阻塞自动回流默认最大轮次
pub const DEFAULT_AUTO_CRITIC_REPLAN_MAX_ROUNDS: u32 = 2;

fn default_auto_critic_replan_max_rounds() -> u32 {
    DEFAULT_AUTO_CRITIC_REPLAN_MAX_ROUNDS
}

/// 将挑刺阻塞自动回流轮次钳位至 `1..=10`
pub fn clamp_auto_critic_replan_max_rounds(rounds: u32) -> u32 {
    rounds.clamp(1, 10)
}

/// 全局工作流默认配置（持久化于 `~/.arbiter/flow_defaults.json`）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalFlowDefaults {
    /// 单一工作流返工上限（代码审阅打回与方案挑刺回流共用，`1..=10`，默认 2）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rework_rounds: Option<u32>,
    /// 历史只读迁移字段：仅反序列化读取，不再写出
    #[serde(default = "default_auto_critic_replan_max_rounds", skip_serializing)]
    pub auto_critic_replan_max_rounds: u32,
    /// 全局自动审阅返工轮次上限（`1..=10`，默认 2）
    /// 历史只读迁移字段：仅反序列化读取，不再写出
    #[serde(default = "default_max_auto_review_rounds", skip_serializing)]
    pub max_auto_review_rounds: u32,
}

impl Default for GlobalFlowDefaults {
    fn default() -> Self {
        Self {
            max_rework_rounds: Some(DEFAULT_AUTO_CRITIC_REPLAN_MAX_ROUNDS),
            auto_critic_replan_max_rounds: default_auto_critic_replan_max_rounds(),
            max_auto_review_rounds: default_max_auto_review_rounds(),
        }
    }
}

/// 返回全局工作流默认配置文件路径（`~/.arbiter/flow_defaults.json`）
pub fn flow_defaults_path(arbiter_home: &Path) -> PathBuf {
    arbiter_home.join("flow_defaults.json")
}

/// 由历史两套返工上限字段推导统一上限（均未改动时为默认 2；仅显式改动者优先，两者都改时取较大值）
fn resolve_legacy_rework_max_rounds(critic_rounds: u32, review_rounds: u32) -> u32 {
    let critic = critic_rounds.clamp(1, 10);
    let review = review_rounds.clamp(1, 10);
    let critic_changed = critic != default_auto_critic_replan_max_rounds();
    let review_changed = review != default_max_auto_review_rounds();
    match (critic_changed, review_changed) {
        (true, true) => critic.max(review),
        (true, false) => critic,
        (false, true) => review,
        (false, false) => default_auto_critic_replan_max_rounds(),
    }
}

/// 读取全局工作流默认配置（文件缺失或损坏时回退默认值，并将轮次钳位至 `1..=10`）
/// 历史两套上限字段仅作迁移读取，新字段缺失时自动继承旧值，随后归一避免旧值复活
pub fn load_global_flow_defaults(arbiter_home: &Path) -> GlobalFlowDefaults {
    let path = flow_defaults_path(arbiter_home);
    let mut defaults: GlobalFlowDefaults = std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let legacy = resolve_legacy_rework_max_rounds(
        defaults.auto_critic_replan_max_rounds,
        defaults.max_auto_review_rounds,
    );
    defaults.max_rework_rounds = Some(defaults.max_rework_rounds.unwrap_or(legacy).clamp(1, 10));
    defaults.auto_critic_replan_max_rounds = default_auto_critic_replan_max_rounds();
    defaults.max_auto_review_rounds = default_max_auto_review_rounds();
    defaults
}

/// 写入全局工作流默认配置（自动钳位至 `1..=10` 并创建父目录；旧字段不再写出）
pub fn save_global_flow_defaults(
    arbiter_home: &Path,
    defaults: &GlobalFlowDefaults,
) -> anyhow::Result<()> {
    let legacy = resolve_legacy_rework_max_rounds(
        defaults.auto_critic_replan_max_rounds,
        defaults.max_auto_review_rounds,
    );
    let normalized = GlobalFlowDefaults {
        max_rework_rounds: Some(defaults.max_rework_rounds.unwrap_or(legacy).clamp(1, 10)),
        auto_critic_replan_max_rounds: default_auto_critic_replan_max_rounds(),
        max_auto_review_rounds: default_max_auto_review_rounds(),
    };
    let path = flow_defaults_path(arbiter_home);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(&normalized)?;
    std::fs::write(path, json)?;
    Ok(())
}

/// 读取全局单一工作流返工上限（已钳位 `1..=10`）
pub fn global_max_rework_rounds(arbiter_home: &Path) -> u32 {
    load_global_flow_defaults(arbiter_home)
        .max_rework_rounds
        .unwrap_or(DEFAULT_AUTO_CRITIC_REPLAN_MAX_ROUNDS)
        .clamp(1, 10)
}

/// 保存全局单一工作流返工上限（自动钳位 `1..=10`，代码审阅与方案挑刺共用）
pub fn save_global_max_rework_rounds(arbiter_home: &Path, max_rounds: u32) -> anyhow::Result<()> {
    let mut defaults = load_global_flow_defaults(arbiter_home);
    defaults.max_rework_rounds = Some(max_rounds.clamp(1, 10));
    save_global_flow_defaults(arbiter_home, &defaults)
}

/// 读取全局挑刺阻塞自动回流默认上限（与代码审阅返工共用单一上限，已钳位 `1..=10`）
pub fn global_auto_critic_replan_max_rounds(arbiter_home: &Path) -> u32 {
    global_max_rework_rounds(arbiter_home)
}

/// 保存全局挑刺阻塞自动回流默认上限（写入单一返工上限，自动钳位 `1..=10`）
pub fn save_global_auto_critic_replan_max_rounds(
    arbiter_home: &Path,
    max_rounds: u32,
) -> anyhow::Result<()> {
    save_global_max_rework_rounds(arbiter_home, max_rounds)
}

/// 读取全局自动审阅返工轮次上限（与方案挑刺回流共用单一上限，已钳位 `1..=10`）
pub fn global_max_auto_review_rounds(arbiter_home: &Path) -> u32 {
    global_max_rework_rounds(arbiter_home)
}

/// 保存全局自动审阅返工轮次上限（写入单一返工上限，不抹除工作区覆写）
pub fn save_global_max_auto_review_rounds(
    arbiter_home: &Path,
    max_rounds: u32,
) -> anyhow::Result<()> {
    save_global_max_rework_rounds(arbiter_home, max_rounds)
}

/// 从未经迁移的工作区历史字段推导返工上限覆写：
/// 旧审阅上限先按显式 override 优先解析（缺失才取历史非默认值），再与旧挑刺上限合并
fn legacy_workspace_rework_rounds_override(ws_cfg: &WorkspaceFlowConfig) -> Option<u32> {
    let legacy_review = ws_cfg.max_auto_review_rounds_override.or_else(|| {
        (ws_cfg.max_auto_review_rounds != default_max_auto_review_rounds())
            .then_some(ws_cfg.max_auto_review_rounds)
    });
    match (legacy_review, ws_cfg.auto_critic_replan_max_rounds) {
        (Some(review), Some(critic)) => Some(review.max(critic)),
        (Some(review), None) => Some(review),
        (None, Some(critic)) => Some(critic),
        (None, None) => None,
    }
}

/// 将存量历史返工上限字段一次性迁移为统一的工作区覆写并归一旧字段（返回是否发生变更）
pub fn migrate_legacy_max_auto_review_rounds(ws_cfg: &mut WorkspaceFlowConfig) -> bool {
    let had_legacy = ws_cfg.max_auto_review_rounds != default_max_auto_review_rounds()
        || ws_cfg.max_auto_review_rounds_override.is_some()
        || ws_cfg.auto_critic_replan_max_rounds.is_some();
    let legacy_override = legacy_workspace_rework_rounds_override(ws_cfg);
    let mut changed = false;
    if let Some(v) = legacy_override
        && ws_cfg.max_rework_rounds_override.is_none()
    {
        ws_cfg.max_rework_rounds_override = Some(v.clamp(1, 10));
        changed = true;
    }
    if had_legacy {
        ws_cfg.max_auto_review_rounds = default_max_auto_review_rounds();
        ws_cfg.max_auto_review_rounds_override = None;
        ws_cfg.auto_critic_replan_max_rounds = None;
        changed = true;
    }
    changed
}

/// 解析工作区生效的单一工作流返工上限（工作区覆写优先，缺失时回退全局默认，并钳位 `1..=10`）
pub fn effective_max_rework_rounds(ws_cfg: &WorkspaceFlowConfig, arbiter_home: &Path) -> u32 {
    if let Some(v) = ws_cfg
        .max_rework_rounds_override
        .or_else(|| legacy_workspace_rework_rounds_override(ws_cfg))
    {
        return v.clamp(1, 10);
    }
    global_max_rework_rounds(arbiter_home)
}

/// 解析工作区生效的挑刺阻塞自动回流上限（与代码审阅返工共用单一上限）
pub fn effective_auto_critic_replan_max_rounds(
    ws_cfg: &WorkspaceFlowConfig,
    global_default: u32,
) -> u32 {
    ws_cfg
        .max_rework_rounds_override
        .or_else(|| legacy_workspace_rework_rounds_override(ws_cfg))
        .unwrap_or(global_default)
        .clamp(1, 10)
}

/// 解析工作区生效的自动审阅返工轮次上限（与方案挑刺回流共用单一上限）
pub fn effective_max_auto_review_rounds(ws_cfg: &WorkspaceFlowConfig, arbiter_home: &Path) -> u32 {
    effective_max_rework_rounds(ws_cfg, arbiter_home)
}

/// 需求中途变更修订记录
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpecAmendment {
    pub revision: u32,
    pub timestamp: i64,
    pub actor: String,
    pub reason: String,
    #[serde(default)]
    pub only_proposal: bool,
    #[serde(default)]
    pub proposal_version: u32,
    #[serde(default)]
    pub source_bug_ids: Vec<u32>,
}

/// 需求级共享决策记录（用于跨仓契约/接口对齐广播）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DecisionEntry {
    pub timestamp: i64,
    pub actor: String,
    pub content: String,
}

/// 结构化代码审查问题条目
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewFinding {
    pub id: String,
    #[serde(default = "default_finding_severity")]
    pub severity: String,
    #[serde(default)]
    pub repo: String,
    pub file: String,
    #[serde(default)]
    pub line: u32,
    pub comment: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub resolved: bool,
}

fn default_finding_severity() -> String {
    "major".to_string()
}

/// 验证清单检查项类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowCheckKind {
    #[default]
    Command,
    WaitGate,
    Manual,
}

impl FlowCheckKind {
    pub fn label(&self) -> &'static str {
        match self {
            FlowCheckKind::Command => "命令检查",
            FlowCheckKind::WaitGate => "等待门禁",
            FlowCheckKind::Manual => "人工验收",
        }
    }
}

/// 验证清单检查项状态
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowCheckStatus {
    #[default]
    Pending,
    Running,
    Passed,
    Failed,
    Stale,
}

impl FlowCheckStatus {
    pub fn label(&self) -> &'static str {
        match self {
            FlowCheckStatus::Pending => "待执行",
            FlowCheckStatus::Running => "执行中",
            FlowCheckStatus::Passed => "已通过",
            FlowCheckStatus::Failed => "未通过",
            FlowCheckStatus::Stale => "需重验",
        }
    }
}

/// 需求级验证清单检查项
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FlowCheckItem {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: FlowCheckKind,
    #[serde(default)]
    pub repo_name: Option<String>,
    #[serde(default)]
    pub command: String,
    #[serde(default = "default_true_bool")]
    pub required: bool,
    #[serde(default)]
    pub status: FlowCheckStatus,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub output_tail: String,
    #[serde(default)]
    pub updated_at: i64,
}

fn default_true_bool() -> bool {
    true
}

/// 仓库范围调整建议类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoScopeSuggestionKind {
    Missing,
    #[serde(alias = "auto-mounted")]
    AutoMounted,
    Reference,
    Redundant,
}

impl RepoScopeSuggestionKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            RepoScopeSuggestionKind::Missing => "missing",
            RepoScopeSuggestionKind::AutoMounted => "auto-mounted",
            RepoScopeSuggestionKind::Reference => "reference",
            RepoScopeSuggestionKind::Redundant => "redundant",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            RepoScopeSuggestionKind::Missing => "漏选仓",
            RepoScopeSuggestionKind::AutoMounted => "自动挂载",
            RepoScopeSuggestionKind::Reference => "参考仓",
            RepoScopeSuggestionKind::Redundant => "冗余仓",
        }
    }

    pub fn from_str_lossy(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "missing" => Some(Self::Missing),
            "auto-mounted" | "auto_mounted" => Some(Self::AutoMounted),
            "reference" => Some(Self::Reference),
            "redundant" => Some(Self::Redundant),
            _ => None,
        }
    }
}

/// 仓库范围调整建议处理状态
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoScopeSuggestionStatus {
    #[default]
    Pending,
    Applied,
    ConvertedToRef,
    Reverted,
    Dismissed,
}

impl RepoScopeSuggestionStatus {
    pub fn label(&self) -> &'static str {
        match self {
            RepoScopeSuggestionStatus::Pending => "待处理",
            RepoScopeSuggestionStatus::Applied => "已应用",
            RepoScopeSuggestionStatus::ConvertedToRef => "已转参考仓",
            RepoScopeSuggestionStatus::Reverted => "已撤销",
            RepoScopeSuggestionStatus::Dismissed => "已忽略",
        }
    }
}

/// 仓库范围调整建议条目（持久化于 FlowRuntimeOverlay）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepoScopeSuggestion {
    pub id: String,
    pub repo_name: String,
    pub kind: RepoScopeSuggestionKind,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub status: RepoScopeSuggestionStatus,
    #[serde(default)]
    pub paused_planning: bool,
    #[serde(default)]
    pub source_agent: Option<String>,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
}

impl RepoScopeSuggestion {
    /// 判断是否为当前有效范围调整建议（排除历史遗留 `Reference` 类型）
    pub fn is_active_scope_suggestion(&self) -> bool {
        self.kind != RepoScopeSuggestionKind::Reference
    }

    /// 判断是否为当前正在阻塞规划续跑的待处理建议
    pub fn is_pending_paused_blocker(&self) -> bool {
        self.is_active_scope_suggestion()
            && self.status == RepoScopeSuggestionStatus::Pending
            && self.paused_planning
    }
}

/// 收集当前变更中已标记为冗余且仍生效（`Pending` 或 `Applied`）的仓库名集合（`Dismissed` 不扣除）
pub fn redundant_repo_names(overlay: Option<&FlowRuntimeOverlay>) -> HashSet<String> {
    let Some(overlay) = overlay else {
        return HashSet::new();
    };
    overlay
        .repo_scope_suggestions
        .iter()
        .filter(|s| {
            s.kind == RepoScopeSuggestionKind::Redundant
                && matches!(
                    s.status,
                    RepoScopeSuggestionStatus::Pending | RepoScopeSuggestionStatus::Applied
                )
        })
        .map(|s| s.repo_name.clone())
        .collect()
}

/// 过滤剔除已标记冗余（`Pending` / `Applied`）的业务子仓（`Dismissed` 保留）
pub fn filter_effective_business_repos<'a>(
    biz_repos: &[&'a MountedSubRepo],
    overlay: Option<&FlowRuntimeOverlay>,
) -> Vec<&'a MountedSubRepo> {
    let redundant = redundant_repo_names(overlay);
    if redundant.is_empty() {
        return biz_repos.to_vec();
    }
    biz_repos
        .iter()
        .copied()
        .filter(|r| !redundant.contains(r.repo_name.as_str()))
        .collect()
}

/// 过滤剔除名称命中冗余仓集合的 `(repo_name, path)` 元组
pub fn filter_effective_repo_pairs(
    repos: Vec<(String, PathBuf)>,
    overlay: Option<&FlowRuntimeOverlay>,
) -> Vec<(String, PathBuf)> {
    let redundant = redundant_repo_names(overlay);
    if redundant.is_empty() {
        return repos;
    }
    repos
        .into_iter()
        .filter(|(name, _)| !redundant.contains(name.as_str()))
        .collect()
}

/// 在扣除冗余仓后的有效业务仓集合中解析主仓名：若显式主仓仍在有效仓内则保持，否则回退首个有效仓
pub fn resolve_effective_primary_repo_name(
    configured_primary: Option<&str>,
    effective_repos: &[&MountedSubRepo],
) -> Option<String> {
    if let Some(explicit) = configured_primary.map(str::trim).filter(|s| !s.is_empty()) {
        if effective_repos.iter().any(|r| r.repo_name == explicit) {
            return Some(explicit.to_string());
        }
    }
    effective_repos.first().map(|r| r.repo_name.clone())
}

pub use arbiter_plugin::{
    compute_effective_design_docs_sha256, compute_effective_design_docs_sha256_with_primary,
    compute_matching_legacy_effective_design_docs_sha256,
    compute_matching_legacy_effective_design_docs_sha256_with_primary,
};

/// 工作区级 SpecFlow 配置（持久化于 ~/.arbiter/workspaces/<ws>/spec_flow.json）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceFlowConfig {
    #[serde(default)]
    pub mode: FlowMode,
    #[serde(default)]
    pub spec_root: Option<PathBuf>,
    #[serde(default)]
    pub store_id: Option<String>,
    #[serde(default)]
    pub active_change: Option<String>,
    #[serde(default = "default_revision")]
    pub revision: u32,
    #[serde(default)]
    pub amendments: Vec<SpecAmendment>,
    #[serde(default)]
    pub change_id: Option<String>,
    /// 单一工作流返工上限工作区覆写（`None` 表示跟随全局默认；代码审阅与方案挑刺共用）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rework_rounds_override: Option<u32>,
    /// 历史持久化字段：仅作迁移读取，不再写出
    #[serde(default = "default_max_auto_review_rounds", skip_serializing)]
    pub max_auto_review_rounds: u32,
    /// 历史只读迁移字段：仅反序列化读取，不再写出
    #[serde(default, skip_serializing)]
    pub max_auto_review_rounds_override: Option<u32>,
    #[serde(default)]
    pub decisions: Vec<DecisionEntry>,
    #[serde(default = "default_true_bool")]
    pub auto_mount_missing_repos: bool,
    #[serde(default)]
    pub stage_agent_routes: Option<StageAgentRoutes>,
    /// 挑刺阻塞后是否自动回流给规划终端增量修订（默认开启，可持久化关闭）
    #[serde(default = "default_true_bool")]
    pub auto_critic_replan: bool,
    /// 并行开发 / 提交审查是否开启外部代码交叉互审（缺省开启；存量显式 false 原样保留，与方案挑刺解耦）
    #[serde(default = "default_true_bool")]
    pub external_code_review: bool,
    /// 工作区变更绑定代次（切换 spec_root / active_change / mode 时递增）
    #[serde(default)]
    pub flow_bind_gen: u64,
    /// 方案挑刺派发单调递增 ID 计数器
    #[serde(default)]
    pub next_critic_dispatch_id: u64,
    /// 各终端历史上发起挑刺派发的累计次数（单调递增，永不回减）
    #[serde(default)]
    pub critic_dispatch_counts_by_agent: HashMap<String, u32>,
    /// 历史只读迁移字段：仅反序列化读取，不再写出
    #[serde(default, skip_serializing)]
    pub auto_critic_replan_max_rounds: Option<u32>,
}

impl Default for WorkspaceFlowConfig {
    fn default() -> Self {
        Self {
            mode: FlowMode::default(),
            spec_root: None,
            store_id: None,
            active_change: None,
            revision: 1,
            amendments: Vec::new(),
            change_id: None,
            max_rework_rounds_override: None,
            max_auto_review_rounds: 2,
            max_auto_review_rounds_override: None,
            decisions: Vec::new(),
            auto_mount_missing_repos: true,
            stage_agent_routes: None,
            auto_critic_replan: true,
            external_code_review: true,
            flow_bind_gen: 0,
            next_critic_dispatch_id: 0,
            critic_dispatch_counts_by_agent: HashMap::new(),
            auto_critic_replan_max_rounds: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FlowTaskEvent {
    pub timestamp: i64,
    pub actor: String,
    pub kind: String,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FlowTask {
    pub key: String,
    #[serde(default)]
    pub group: String,
    pub title: String,
    #[serde(default)]
    pub status: SwarmTaskStatus,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub reviewer: Option<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub review_rounds: u32,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub history: Vec<FlowTaskEvent>,
    #[serde(default)]
    pub stop_hook_hint: bool,
    #[serde(default = "default_revision")]
    pub revision: u32,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub findings: Vec<ReviewFinding>,
    #[serde(default)]
    pub escalated: bool,
    /// 最近一次进入 `Review` 态时是否已成功向独立代码审查终端自动投递审查交接包
    #[serde(default)]
    pub review_delivered: bool,
    /// 审查投递状态机；冷加载时由旧 `review_delivered: true` 映射为 `Delivered`
    #[serde(default)]
    pub review_dispatch_state: ReviewDispatchState,
    #[serde(default, deserialize_with = "deserialize_review_dispatch_id")]
    pub active_review_dispatch_id: Option<String>,
    /// 所属合并代码审查批次令牌（批次汇聚/投递时写盘，供 `spec review-batch` 与单任务兼容校验）
    #[serde(default, deserialize_with = "deserialize_review_dispatch_id")]
    pub review_batch_id: Option<String>,
    #[serde(default)]
    pub review_dispatch_actor: Option<String>,
    /// 仅供派发失败对账，看板不读取
    #[serde(default)]
    pub review_dispatch_note: String,
    /// 提交审查时显式声明的本任务已确认改动文件列表
    #[serde(default)]
    pub submitted_files: Vec<String>,
    /// 提交审查时显式声明的本任务已确认提交列表
    #[serde(default)]
    pub submitted_commits: Vec<String>,
    /// 任务认领时记录的各挂载仓库基准 HEAD 提交 SHA
    #[serde(default)]
    pub base_head_commits: HashMap<String, String>,
    /// 任务所属业务仓名（来自实际解析的任务文件来源仓）
    #[serde(default)]
    pub source_repo: Option<String>,
    /// 当前或最近一次并行波次自动续推派发令牌（Phase 2 标 `Doing` 时写入，确认交接/退回或离开 `Doing` 时清除）
    #[serde(default)]
    pub active_wave_dispatch_id: Option<String>,
    /// 最近一次超轮次升级「重置轮次并继续返工」（Phase 2 提交时写入的 dispatch_id，供旧返工包精确对账剔除）
    #[serde(default)]
    pub active_escalation_reset_dispatch_id: Option<String>,
    /// 单任务加轮授权上限（仅升级态「加一轮并继续返工」授予，绝不改写全局/工作区上限）
    #[serde(default)]
    pub authorized_max_review_rounds: Option<u32>,
    /// 并行波次/组派发写入的共享批次标识（多批次隔离与末次提交时间推导）
    #[serde(default)]
    pub active_batch_id: Option<String>,
    /// 严格互审 `spec submit` 时记录的非人类提交人（防自审双作者集合之一，批审/重派禁止覆盖）
    #[serde(default)]
    pub review_submitter: Option<String>,
    /// 提交审查时间戳（毫秒，用于同批汇聚计时）
    #[serde(default)]
    pub review_submitted_at_ms: Option<i64>,
    /// 返工派发三阶段持久记录（区分入箱前崩溃、已出队与 `Uncertain`）
    #[serde(default)]
    pub pending_rework_dispatch: Option<PendingReworkDispatch>,
}

/// 外部代码审查包投递阶段（落盘后才对外放行，崩溃可对账自愈）
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDispatchState {
    #[default]
    Idle,
    Queued,
    InFlight,
    Delivered,
    Failed,
}

/// 兼容旧预览版持久化和 IPC 请求中的数字轮次。
pub(crate) fn deserialize_review_dispatch_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum DispatchId {
        Text(String),
        Legacy(u64),
    }

    Ok(
        Option::<DispatchId>::deserialize(deserializer)?.map(|id| match id {
            DispatchId::Text(value) => value,
            DispatchId::Legacy(value) => value.to_string(),
        }),
    )
}

impl FlowTask {
    /// 退出或重置审查态时统一清零投递状态机（含旧 `review_delivered` 镜像与合并审查批次令牌）
    pub fn clear_review_dispatch(&mut self) {
        self.review_delivered = false;
        self.review_dispatch_state = ReviewDispatchState::Idle;
        self.active_review_dispatch_id = None;
        self.review_batch_id = None;
        self.review_dispatch_actor = None;
        self.review_dispatch_note.clear();
        self.review_submitter = None;
        self.review_submitted_at_ms = None;
    }

    /// 任务退出 `Doing`/`Review` 或完成时清除共享批次归属（由单一事实源 overlay 驱动汇聚）
    pub fn clear_active_batch_id(&mut self) {
        self.active_batch_id = None;
    }

    /// 任务退出本轮返工/审查流程时清除升级重置返工派发记录与活动令牌
    pub fn clear_pending_rework_dispatch(&mut self) {
        self.pending_rework_dispatch = None;
        self.active_escalation_reset_dispatch_id = None;
    }
}

/// 持久化双作者集合 `{assignee, review_submitter}`（兼容回退非人类 `review_dispatch_actor`）：
/// 去 `@`、排除人类保留名与空串；调用方仅应以其作为防自审排除集，审批人仅作比对对象。
pub fn persisted_review_authors(task: &FlowTask) -> HashSet<String> {
    let normalize_ai = |raw: &str| -> Option<String> {
        let clean = raw.trim().trim_start_matches('@').trim().to_string();
        if clean.is_empty()
            || is_human_actor(&clean)
            || matches!(clean.as_str(), "system" | "tasks.md" | "board" | "desktop")
        {
            None
        } else {
            Some(clean)
        }
    };
    let mut out = HashSet::new();
    if let Some(a) = task.assignee.as_deref().and_then(normalize_ai) {
        out.insert(a);
    }
    let submitter = task
        .review_submitter
        .as_deref()
        .and_then(normalize_ai)
        .or_else(|| task.review_dispatch_actor.as_deref().and_then(normalize_ai));
    if let Some(s) = submitter {
        out.insert(s);
    }
    out
}

/// Proposal 文档基线快照元数据（用于检测外部规范仓与本地内容漂移）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProposalBaseline {
    pub content_sha256: String,
    #[serde(default = "default_revision")]
    pub version: u32,
    #[serde(default)]
    pub git_commit: Option<String>,
    #[serde(default)]
    pub recorded_at: i64,
    #[serde(default)]
    pub snapshot_rel_path: String,
}

/// 阶段流转事件类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageFlowKind {
    Advance,
    Rollback,
    Skip,
    StageDeliver,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchiveSource {
    pub spec_root: PathBuf,
    pub change: String,
}

/// 阶段流转历史事件记录
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StageFlowEvent {
    pub timestamp: i64,
    pub stage: String,
    pub from_step: u8,
    pub to_step: u8,
    pub kind: StageFlowKind,
    #[serde(default)]
    pub actor: String,
    #[serde(default)]
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_source: Option<ArchiveSource>,
}

/// 多轮交付检查点记录
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryRecord {
    pub id: String,
    pub timestamp: i64,
    pub scope: String,
    #[serde(default)]
    pub proposal_version: u32,
    #[serde(default)]
    pub design_revision: u32,
    pub repo_name: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub commit_sha: Option<String>,
    #[serde(default)]
    pub commit_subject: String,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub included_task_keys: Vec<String>,
    #[serde(default)]
    pub included_bug_ids: Vec<u32>,
    #[serde(default)]
    pub pushed: bool,
}

/// 提案影响探索的待拍板上下文。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingAmendExplore {
    pub proposal_version: u32,
    pub proposal_sha256: String,
    pub summary_path: PathBuf,
    pub agent_name: String,
    pub terminal_instance_id: Uuid,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub source_bug_ids: Vec<u32>,
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub banner_dismissed: bool,
    #[serde(default)]
    pub external_drift: bool,
    #[serde(default)]
    pub target_proposal_sha256: Option<String>,
    #[serde(default)]
    pub target_sync_source: Option<String>,
    /// 无关上下文的探索占槽在提案版本未超过该值前被保留（跨无害直改重锚定）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained_through_proposal_version: Option<u32>,
}

impl PendingAmendExplore {
    pub fn matches_session(
        &self,
        agent_name: &str,
        terminal_instance_id: Uuid,
        session_id: Option<&str>,
    ) -> bool {
        self.agent_name == agent_name
            && (self.terminal_instance_id == terminal_instance_id
                || self
                    .session_id
                    .as_deref()
                    .is_some_and(|id| Some(id) == session_id))
    }
}

/// 判断全局待拍板探索是否与当前弹窗探索上下文一致：
/// 对比排序去重后的 `source_bug_ids` 与 `external_drift` 布尔标志。
pub fn same_amend_explore_context(
    pending: &PendingAmendExplore,
    modal_source_bug_ids: &[u32],
    modal_external_recompute: bool,
) -> bool {
    fn normalized(mut ids: Vec<u32>) -> Vec<u32> {
        ids.sort_unstable();
        ids.dedup();
        ids
    }
    pending.external_drift == modal_external_recompute
        && normalized(pending.source_bug_ids.clone()) == normalized(modal_source_bug_ids.to_vec())
}

/// 格式化待拍板探索的占槽来源：外部变更重算 / BUG 编号清单 / 自由需求修订描述。
pub fn format_amend_explore_source_label(pending: &PendingAmendExplore) -> String {
    if pending.external_drift {
        return "外部变更重算".to_string();
    }
    let mut ids = pending.source_bug_ids.clone();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return "自由需求修订".to_string();
    }
    ids.iter()
        .map(|id| format!("BUG-{id}"))
        .collect::<Vec<_>>()
        .join("、")
}

/// 记录由 `flow_sync_design_from_disk` 清除的外部定稿影响评估上下文，供 GUI / CLI 刷新精准清理在线终端派发态与会话选择。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClearedExternalAmendExplore {
    pub agent_name: String,
    pub terminal_instance_id: Uuid,
    #[serde(default)]
    pub session_id: Option<String>,
    pub summary_path: PathBuf,
    #[serde(default)]
    pub cleared_at: u64,
}

/// 编排运行时叠加层（~/.arbiter/workspaces/<ws>/flows/<slug>.json）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowRuntimeOverlay {
    #[serde(default = "default_next_id")]
    pub next_scratch_id: u32,
    #[serde(default)]
    pub tasks: Vec<FlowTask>,
    #[serde(default)]
    pub checks: Vec<FlowCheckItem>,
    #[serde(default = "default_next_id")]
    pub next_check_id: u32,
    #[serde(default)]
    pub proposal_version: u32,
    #[serde(default)]
    pub design_synced_version: u32,
    #[serde(default)]
    pub design_revision: u32,
    #[serde(default)]
    pub last_content_design_revision: u32,
    #[serde(default)]
    pub design_docs_sha256: Option<String>,
    #[serde(default)]
    pub tasks_synced_design_rev: u32,
    #[serde(default)]
    pub proposal_baseline: Option<ProposalBaseline>,
    #[serde(default)]
    pub pending_amend_explore: Option<PendingAmendExplore>,
    #[serde(default)]
    pub cleared_external_amend_explore: Option<ClearedExternalAmendExplore>,
    #[serde(default)]
    pub proposal_content_drifted: bool,
    #[serde(skip)]
    pub design_sync_in_progress: bool,
    #[serde(default)]
    pub last_drift_alert_sha256: Option<String>,
    #[serde(default)]
    pub stage_history: Vec<StageFlowEvent>,
    #[serde(default)]
    pub design_critic_reviewed_version: Option<u32>,
    #[serde(default)]
    pub design_critic_reviewed_design_rev: Option<u32>,
    #[serde(default)]
    pub repo_scope_suggestions: Vec<RepoScopeSuggestion>,
    #[serde(default)]
    pub design_critic_verdict: Option<CriticVerdict>,
    #[serde(default)]
    pub design_critic_dispatched_version: Option<u32>,
    #[serde(default)]
    pub design_critic_dispatched_design_rev: Option<u32>,
    #[serde(default)]
    pub validate_snapshot: Option<ValidateSnapshot>,
    #[serde(default)]
    pub bugs: Vec<BugRecord>,
    #[serde(default = "default_next_id")]
    pub next_bug_id: u32,
    #[serde(default)]
    pub deliveries: Vec<DeliveryRecord>,
    /// 已自动派发方案挑刺的 `(proposal_version, design_revision)` 幂等键
    #[serde(default)]
    pub auto_critic_last_key: Option<(u32, u32)>,
    /// 已自动回流修订的 `(proposal_version, design_revision)` 幂等键
    #[serde(default)]
    pub auto_replan_last_key: Option<(u32, u32)>,
    /// 当前提案版本阻塞后自动回流修订的累计轮次
    #[serde(default)]
    pub auto_critic_replan_rounds: u32,
    /// 方案同步写盘置位的自动挑刺事件门禁键（存量未挑刺旧变更默认 `None` 不误触发）
    #[serde(default)]
    pub pending_auto_critic_key: Option<(u32, u32)>,
    /// 当前或最近一次持久化方案挑刺唯一派发绑定记录
    #[serde(default)]
    pub active_critic_dispatch: Option<PersistedCriticDispatch>,
    /// 存量兼容：升级前未写入 `active_critic_dispatch` 时的挑刺派发终端名
    #[serde(default)]
    pub design_critic_dispatched_agent: Option<String>,
    /// 按变更隔离的静态预检忽略仓库列表
    #[serde(default)]
    pub precheck_ignored_repos: Vec<String>,
    /// 存量 `WorktreeSpec.ref_repos` 是否已一次性迁入本变更 `precheck_ignored_repos`
    #[serde(default)]
    pub precheck_ignored_migrated: bool,
    /// 因对应业务仓临时标记为冗余而暂存的任务状态（排除期间不展示不派发，撤销冗余后按来源仓与仓内键恢复）
    #[serde(default)]
    pub parked_redundant_tasks: Vec<FlowTask>,
    /// 当前变更待汇聚代码审查批次进度摘要（运行时同步投影，兼容旧 JSON 反序列化）
    #[serde(default)]
    pub pending_review_batch: Option<PendingReviewBatchSummary>,
    /// 早期批次开启时间兼容只读投影（批次计时真实来源为同 `active_batch_id` 组内 `review_submitted_at_ms` 最小值）
    #[serde(default)]
    pub review_batch_opened_at_ms: Option<u64>,
    /// 当前变更活跃的一键并行开发跨波次自动续推会话（兼容旧 JSON 反序列化）
    #[serde(default)]
    pub active_parallel_apply: Option<ParallelApplySession>,
    /// 会话被替换或清态时保留的未闭合波次记录（`Uncertain`/在途投递等待结算，兼容旧 JSON 反序列化）
    #[serde(default)]
    pub retired_wave_dispatches: Vec<PendingWaveDispatchRecord>,
}

/// 并行波次自动续推的底层投递状态（区分零写入与不确定写入，防止重发或误退 `Todo`）
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WaveDispatchDeliveryState {
    #[default]
    Queued,
    Uncertain,
}

/// 持久化等待投递的并行波次续推记录
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingWaveDispatchRecord {
    pub dispatch_id: String,
    pub wave_number: u32,
    pub agent_name: String,
    #[serde(default)]
    pub task_keys: Vec<String>,
    #[serde(default)]
    pub state: WaveDispatchDeliveryState,
}

/// 持久化等待投递的返工续推记录（区分入箱前崩溃、已出队交付与不确定写入）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingReworkDispatch {
    pub dispatch_id: String,
    #[serde(default)]
    pub state: WaveDispatchDeliveryState,
    /// 返工派发前的单任务授权上限（入箱失败回滚时还原）
    #[serde(default)]
    pub prev_authorized_max_review_rounds: Option<u32>,
}

/// 持久化「一键并行开发」跨波次自动续推会话状态（兼容存量 `flows/<slug>.json`）
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ParallelApplySession {
    #[serde(default)]
    pub session_uid: String,
    #[serde(default)]
    pub orchestrator_agent: String,
    #[serde(default)]
    pub terminal_instance_id: Option<Uuid>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub wave_number: u32,
    #[serde(default)]
    pub started_at: i64,
    #[serde(default)]
    pub pending_wave_dispatches: Vec<PendingWaveDispatchRecord>,
}

/// 收件箱消息携带的并行波次自动续推元数据
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ParallelWaveContinueMeta {
    pub workspace_id: Uuid,
    pub change_key: String,
    pub bind_gen: u64,
    pub session_uid: String,
    pub dispatch_id: String,
    pub wave_number: u32,
    pub agent_name: String,
    #[serde(default)]
    pub terminal_instance_id: Option<Uuid>,
    #[serde(default)]
    pub cli_session_id: Option<String>,
    #[serde(default)]
    pub task_keys: Vec<String>,
}

/// 待汇聚代码审查批次进度摘要（供 UI 展示「等待批次完成 (m/n)」与「立即合并审查 (m)」）
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingReviewBatchSummary {
    pub batch_id: String,
    #[serde(default)]
    pub pending_count: usize,
    #[serde(default)]
    pub total_count: usize,
    #[serde(default)]
    pub task_keys: Vec<String>,
    #[serde(default)]
    pub opened_at_ms: u64,
    #[serde(default)]
    pub last_submit_at_ms: u64,
}

/// 持久化方案挑刺派发状态（三阶段提交与消费防重）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CriticDispatchState {
    PendingCommit,
    Committed,
    Consumed,
}

/// 持久化方案挑刺唯一派发绑定记录
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PersistedCriticDispatch {
    pub dispatch_id: u64,
    pub change_key: String,
    pub proposal_version: u32,
    pub design_revision: u32,
    pub bind_gen: u64,
    pub agent_name: String,
    pub state: CriticDispatchState,
    #[serde(default)]
    pub require_explicit_dispatch_id: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CriticOutcome {
    Pass,
    Block,
}

/// 最近一次方案挑刺结论
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CriticVerdict {
    pub version: u32,
    #[serde(default)]
    pub design_revision: u32,
    pub outcome: CriticOutcome,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub reporter: String,
    pub at: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub suppress_auto_replan: bool,
}

/// 规范校验结果快照（source 为 `ui` 或 `ctl`）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidateSnapshot {
    pub ok: bool,
    #[serde(default)]
    pub report: String,
    pub fingerprint: u64,
    #[serde(default)]
    pub docs_sha256: Option<String>,
    pub at: i64,
    pub source: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BugSeverity {
    P0,
    P1,
    #[default]
    P2,
    P3,
}

impl BugSeverity {
    pub fn as_str(&self) -> &'static str {
        match self {
            BugSeverity::P0 => "P0",
            BugSeverity::P1 => "P1",
            BugSeverity::P2 => "P2",
            BugSeverity::P3 => "P3",
        }
    }

    pub fn from_str_lossy(s: &str) -> Option<Self> {
        match s.trim().to_ascii_uppercase().as_str() {
            "P0" => Some(Self::P0),
            "P1" => Some(Self::P1),
            "P2" => Some(Self::P2),
            "P3" => Some(Self::P3),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BugKind {
    Impl,
    Design,
    Requirement,
    Invalid,
}

impl BugKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            BugKind::Impl => "impl",
            BugKind::Design => "design",
            BugKind::Requirement => "requirement",
            BugKind::Invalid => "invalid",
        }
    }

    pub fn from_str_lossy(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "impl" => Some(Self::Impl),
            "design" => Some(Self::Design),
            "requirement" => Some(Self::Requirement),
            "invalid" => Some(Self::Invalid),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BugTriage {
    pub kind: BugKind,
    /// AI 建议严重级别（非确认阶段仅记录建议，不覆盖 `BugRecord.severity`）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_severity: Option<BugSeverity>,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub suggested_by: String,
    #[serde(default)]
    pub confirmed: bool,
    #[serde(default)]
    pub confirmed_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BugEvent {
    pub at: i64,
    pub action: String,
    #[serde(default)]
    pub actor: String,
    #[serde(default)]
    pub note: String,
}

/// 需求类 Bug 需求变更来源路径
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BugReqChangeSource {
    DeveloperAmend,
    ExternalPmUpdate,
}

/// 需求类 Bug 需求变更联动状态
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BugReqChangeStatus {
    LocalAmending,
    ExternalPending,
    ProposalSynced,
}

/// 测试缺陷记录（阶段由 `bug_stage` 推导，不持久化独立状态）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BugRecord {
    pub id: u32,
    pub title: String,
    #[serde(default)]
    pub severity: BugSeverity,
    /// 是否由用户显式手动调级（缺省 false，兼容存量缺失字段流程）
    #[serde(default)]
    pub severity_manually_set: bool,
    #[serde(default)]
    pub related_task: Option<String>,
    #[serde(default)]
    pub reporter: String,
    pub created_at: i64,
    #[serde(default)]
    pub attachments: Vec<String>,
    pub doc_path: String,
    #[serde(default)]
    pub triage: Option<BugTriage>,
    #[serde(default)]
    pub revision_pending: bool,
    #[serde(default)]
    pub revision_dispatched_at: Option<i64>,
    #[serde(default)]
    pub fix_task_key: Option<String>,
    #[serde(default)]
    pub closed_at: Option<i64>,
    #[serde(default)]
    pub close_reason: Option<String>,
    #[serde(default)]
    pub history: Vec<BugEvent>,
    #[serde(default)]
    pub req_change_source: Option<BugReqChangeSource>,
    #[serde(default)]
    pub req_change_status: Option<BugReqChangeStatus>,
    #[serde(default)]
    pub req_external_note: Option<String>,
    #[serde(default)]
    pub linked_proposal_version: Option<u32>,
    #[serde(default)]
    pub linked_amendment_rev: Option<u32>,
    /// 是否由极速直通完成（`spec done` / 极速 `spec submit`）闭合；仅此类缺陷在重开时自动重开
    #[serde(default)]
    pub closed_by_direct_done: bool,
    /// 确认或升级为 `BugKind::Design` 并置 `revision_pending` 时记录的方案修订基线版本
    #[serde(default)]
    pub revision_baseline_design_rev: Option<u32>,
    /// 确认或升级为 `BugKind::Design` 并置 `revision_pending` 时记录的规范化方案文档指纹基线
    #[serde(default)]
    pub revision_baseline_design_sha256: Option<String>,
}

/// 由 Bug 与任务状态推导阶段：已关闭 / 待归因 / 待分流 / 等产品改需求 / 修订中 / 待验证 / 修复中
pub fn bug_stage(bug: &BugRecord, tasks: &[FlowTask]) -> &'static str {
    if bug.closed_at.is_some() {
        return "已关闭";
    }
    let Some(triage) = bug.triage.as_ref().filter(|t| t.confirmed) else {
        return "待归因";
    };
    if triage.kind == BugKind::Requirement {
        match bug.req_change_status {
            Some(BugReqChangeStatus::ExternalPending) => return "等产品改需求",
            None => return "待分流",
            Some(BugReqChangeStatus::LocalAmending | BugReqChangeStatus::ProposalSynced) => {
                if bug.revision_pending || bug.fix_task_key.is_none() {
                    return "修订中";
                }
            }
        }
    }
    if bug.revision_pending {
        return "修订中";
    }
    let fix_status = bug
        .fix_task_key
        .as_deref()
        .and_then(|k| tasks.iter().find(|t| t.key == k))
        .map(|t| t.status);
    if fix_status == Some(SwarmTaskStatus::Review) {
        "待验证"
    } else {
        "修复中"
    }
}

fn default_next_id() -> u32 {
    1
}

impl Default for FlowRuntimeOverlay {
    fn default() -> Self {
        Self {
            next_scratch_id: 1,
            tasks: Vec::new(),
            checks: Vec::new(),
            next_check_id: 1,
            proposal_version: 0,
            design_synced_version: 0,
            design_revision: 0,
            last_content_design_revision: 0,
            design_docs_sha256: None,
            tasks_synced_design_rev: 0,
            proposal_baseline: None,
            pending_amend_explore: None,
            cleared_external_amend_explore: None,
            proposal_content_drifted: false,
            design_sync_in_progress: false,
            last_drift_alert_sha256: None,
            stage_history: Vec::new(),
            design_critic_reviewed_version: None,
            design_critic_reviewed_design_rev: None,
            repo_scope_suggestions: Vec::new(),
            design_critic_verdict: None,
            design_critic_dispatched_version: None,
            design_critic_dispatched_design_rev: None,
            validate_snapshot: None,
            bugs: Vec::new(),
            next_bug_id: 1,
            deliveries: Vec::new(),
            auto_critic_last_key: None,
            auto_replan_last_key: None,
            auto_critic_replan_rounds: 0,
            pending_auto_critic_key: None,
            active_critic_dispatch: None,
            design_critic_dispatched_agent: None,
            precheck_ignored_repos: Vec::new(),
            precheck_ignored_migrated: false,
            parked_redundant_tasks: Vec::new(),
            pending_review_batch: None,
            review_batch_opened_at_ms: None,
            active_parallel_apply: None,
            retired_wave_dispatches: Vec::new(),
        }
    }
}

/// 需求窗口专属阶段标签（与 `StageSlot::Planning` 的 `"planning"` 硬隔离）
pub const REQUIREMENT_PHASE_TAG: &str = "requirement";

/// 校验终端 `phase_tag` 是否为需求阶段会话（兼容历史 `requirement:*`、`planning:amend_explore`、
/// `planning:amend`、`planning:proposal`、`planning:discovery` 与 `proposal`）
pub fn is_requirement_phase_tag(tag: Option<&str>) -> bool {
    let Some(clean) = tag.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let lower = clean.to_ascii_lowercase();
    lower == REQUIREMENT_PHASE_TAG
        || lower.starts_with("requirement:")
        || matches!(
            lower.as_str(),
            "planning:amend_explore"
                | "planning:amend"
                | "planning:proposal"
                | "planning:discovery"
                | "proposal"
        )
}

/// 返回终端 `phase_tag` 的可读阶段名称（用于侧栏 Tooltip 等展示）
pub fn phase_tag_display_label(tag: Option<&str>) -> Option<&'static str> {
    let clean = tag.map(str::trim).filter(|s| !s.is_empty())?;
    let lower = clean.to_ascii_lowercase();
    if is_requirement_phase_tag(Some(clean)) {
        Some("需求")
    } else if lower.starts_with(CODE_REVIEW_PHASE_PREFIX) {
        Some("代码审查")
    } else {
        match StageSlot::from_tag(&lower)? {
            StageSlot::Planning => Some(StageSlot::Planning.label()),
            StageSlot::Review => Some(StageSlot::Review.label()),
            StageSlot::Implement => Some(StageSlot::Implement.label()),
            StageSlot::Merge => Some(StageSlot::Merge.label()),
        }
    }
}

/// 校验终端阶段标签是否兼容目标派发阶段（无标签终端放行，跨阶段已打标终端禁止直连）
pub fn is_terminal_compatible_with_target_phase(
    term_phase_tag: Option<&str>,
    slot: StageSlot,
    target_phase_tag: Option<&str>,
) -> bool {
    let Some(term_tag) = term_phase_tag.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    if let Some(target) = target_phase_tag.map(str::trim).filter(|s| !s.is_empty()) {
        let target_lower = target.to_ascii_lowercase();
        let target_slot = StageSlot::from_tag(target);
        // 作用域标签（代码审查按变更、合并按仓库）在槽位相等放行前强制完整目标精确匹配，
        // 拒绝同槽不同变更/不同仓库复用 ExistingSession。
        let scoped_isolation = target_lower.starts_with(CODE_REVIEW_PHASE_PREFIX)
            || target_lower.starts_with(MERGE_PHASE_PREFIX)
            || matches!(
                target_slot,
                Some(StageSlot::Review) | Some(StageSlot::Merge)
            );
        if scoped_isolation {
            return term_tag.eq_ignore_ascii_case(target);
        }
        if is_requirement_phase_tag(Some(target)) {
            return is_requirement_phase_tag(Some(term_tag));
        }
        if let Some(target_slot) = target_slot {
            return StageSlot::from_tag(term_tag) == Some(target_slot);
        }
        return term_tag.eq_ignore_ascii_case(target);
    }
    StageSlot::from_tag(term_tag) == Some(slot)
}

/// 迁移存量旧 `"planning"` 会话阶段标签（严禁读取 `custom_title`，仅对 `auto_titled == true` 按受信任前缀判定）
///
/// 返回 `true` 表示字段已修改并需要落盘。
pub fn normalize_legacy_phase_tag(
    phase_tag: &mut Option<String>,
    phase_tag_migrated: &mut bool,
    auto_titled: bool,
    session_title: Option<&str>,
) -> bool {
    if *phase_tag_migrated {
        return false;
    }
    let is_legacy_planning = phase_tag
        .as_deref()
        .map(str::trim)
        .is_some_and(|t| t.eq_ignore_ascii_case("planning"));
    if !is_legacy_planning {
        return false;
    }
    let prefix = if auto_titled {
        session_title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|title| {
                title
                    .split_once('·')
                    .map(|(p, _)| p.trim())
                    .unwrap_or(title)
                    .trim()
            })
    } else {
        None
    };
    match prefix {
        Some(
            "需求孵化" | "需求提案" | "需求探索" | "影响探索" | "需求修订" | "修订提案"
            | "提案定稿" | "需求定稿",
        ) => {
            *phase_tag = Some(REQUIREMENT_PHASE_TAG.to_string());
        }
        Some("方案规划" | "技术方案" | "增量重算" | "方案设计" | "方案修订" | "Bug 方案修订") =>
        {
            *phase_tag = Some(StageSlot::Planning.as_tag().to_string());
        }
        _ => {
            *phase_tag = None;
        }
    }
    *phase_tag_migrated = true;
    true
}

/// 变更专属代码审查会话 `phase_tag` 前缀（对应 `StageSlot::Review`）
pub const CODE_REVIEW_PHASE_PREFIX: &str = "code_review:";

/// 生成指定变更键的专属代码审查终端标签 `code_review:<change_key>`
pub fn code_review_phase_tag(change_key: &str) -> String {
    format!("{CODE_REVIEW_PHASE_PREFIX}{}", change_key.trim())
}

/// 仓库专属合并终端 `phase_tag` 前缀（对应独立 `StageSlot::Merge`，严禁借用 implement）
pub const MERGE_PHASE_PREFIX: &str = "merge:";

/// 生成指定业务仓库的专属合并终端标签 `merge:<repo_name>`
pub fn merge_phase_tag(repo_name: &str) -> String {
    format!("{MERGE_PHASE_PREFIX}{}", repo_name.trim())
}

/// 校验终端 `phase_tag` 是否为目标仓库的专属合并会话
pub fn is_merge_phase_tag(tag: Option<&str>, repo_name: &str) -> bool {
    let clean_repo = repo_name.trim();
    if clean_repo.is_empty() {
        return false;
    }
    tag.map(str::trim)
        .is_some_and(|t| t.eq_ignore_ascii_case(&format!("{MERGE_PHASE_PREFIX}{clean_repo}")))
}

/// 校验终端 `phase_tag` 是否为目标变更的专属代码审查会话
pub fn is_code_review_phase_tag(tag: Option<&str>, change_key: &str) -> bool {
    let clean_key = change_key.trim();
    if clean_key.is_empty() {
        return false;
    }
    tag.map(str::trim)
        .is_some_and(|t| t == format!("{CODE_REVIEW_PHASE_PREFIX}{clean_key}"))
}

/// 代码审查槽位 `phase_tag` 兼容性：对应 `StageSlot::Review` 且与目标变更的
/// `code_review:<change_key>` 相容（历史 `review:code` 系列可兼容，设计挑刺
/// `review:design` / `critic` 不兼容）；无标签或非审查槽位一律不兼容。
pub fn review_phase_tag_compatible(phase_tag: Option<&str>, change_key: &str) -> bool {
    let Some(term_tag) = phase_tag.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    if StageSlot::from_tag(term_tag) != Some(StageSlot::Review) {
        return false;
    }
    let term_lower = term_tag.to_ascii_lowercase();
    let clean_key = change_key.trim();
    if !clean_key.is_empty() && term_lower.starts_with(CODE_REVIEW_PHASE_PREFIX) {
        return term_lower
            == format!(
                "{CODE_REVIEW_PHASE_PREFIX}{}",
                clean_key.to_ascii_lowercase()
            );
    }
    !matches!(term_lower.as_str(), "review:design" | "critic")
        && !term_lower.starts_with("review:design:")
        && !term_lower.starts_with("critic:")
}

/// 审查阶段自动复用候选终端的静态路由判定：
/// `session_policy` 必须为 `ReusePhase`（`NewSession` 一律不得隐式复用旧终端）；
/// 仅当路由显式配置了非空 `provider_id` 与 `model` 时才能在本层解析生效值并比对终端（终端空模型不等）；
/// 任一项为空（跟随首选 Agent / 本机默认模型）一律返回 `false`，交由 App 阶段路由解析生效值后统一判定；
/// 且 `phase_tag` 通过 `review_phase_tag_compatible`。
pub fn review_route_matches_terminal(
    route: &StageRouteSlot,
    provider_id: &str,
    model: Option<&str>,
    phase_tag: Option<&str>,
    change_key: &str,
) -> bool {
    if route.session_policy != StageSessionPolicy::ReusePhase {
        return false;
    }
    let Some(expected_provider) = route
        .provider_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    let Some(expected_model) = route
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    if provider_id.trim() != expected_provider {
        return false;
    }
    let Some(actual_model) = model.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    actual_model == expected_model && review_phase_tag_compatible(phase_tag, change_key)
}

/// 审查路由能否在 Hub 侧静态解析出唯一生效目标：
/// 仅 `ReusePhase` 且显式配置非空 `provider_id` 与 `model` 时为真；
/// 否则（NewSession / 跟随首选 Agent / 本机默认模型）需交由 App 阶段路由解析生效值。
pub fn review_route_statically_resolvable(route: &StageRouteSlot) -> bool {
    route.session_policy == StageSessionPolicy::ReusePhase
        && route
            .provider_id
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
        && route
            .model
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
}

pub fn now_unix_ts() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn overlay_storage_key(change: Option<&str>) -> String {
    match change.map(str::trim).filter(|s| !s.is_empty()) {
        Some(slug) => slug
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect(),
        None => "_scratch".to_string(),
    }
}

/// 提交审查投递结果枚举
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewDeliveryOutcome {
    Delivered,
    QueuedBackgroundSpawn,
    QueuedForBatch {
        batch_id: String,
        pending_count: usize,
        total_count: usize,
    },
    NotAutoDelivered,
}

/// `merge_openspec_tasks_with_revision_ex` 合并同步结果
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergeTasksOutcome {
    pub changed: bool,
    pub newly_intercepted: Vec<String>,
    pub revert_done_keys: Vec<String>,
}

/// 将 `tasks.md` 作为事实主干，与本地运行时 Overlay 双向同步
pub fn merge_openspec_tasks(
    md_tasks: &[OpenSpecTaskItem],
    overlay: &mut FlowRuntimeOverlay,
    default_reviewer: Option<&str>,
) -> bool {
    merge_openspec_tasks_with_revision(md_tasks, overlay, default_reviewer, 1)
}

/// 将 `tasks.md` 作为事实主干，与本地运行时 Overlay 双向同步（新建任务赋予指定修订号）
pub fn merge_openspec_tasks_with_revision(
    md_tasks: &[OpenSpecTaskItem],
    overlay: &mut FlowRuntimeOverlay,
    default_reviewer: Option<&str>,
    current_revision: u32,
) -> bool {
    merge_openspec_tasks_with_revision_ex(
        md_tasks,
        overlay,
        default_reviewer,
        current_revision,
        false,
    )
    .changed
}

/// 将 `tasks.md` 作为事实主干双向同步，并返回变更标记、新拦截入 `Review` 及需还原 `[ ]` 的任务 key 列表
pub fn merge_openspec_tasks_with_revision_ex(
    md_tasks: &[OpenSpecTaskItem],
    overlay: &mut FlowRuntimeOverlay,
    default_reviewer: Option<&str>,
    current_revision: u32,
    external_code_review: bool,
) -> MergeTasksOutcome {
    merge_openspec_tasks_with_review_reservation(
        md_tasks,
        overlay,
        default_reviewer,
        current_revision,
        external_code_review,
        |_, _| true,
    )
}

fn legacy_repo_prefix<'a>(key: &'a str, group: &str) -> Option<&'a str> {
    let (prefix, _) = key.split_once(':')?;
    if prefix.is_empty() || prefix != prefix.trim() {
        return None;
    }
    let bracket = format!("[{prefix}]");
    if group == bracket || group.starts_with(&format!("{bracket} ")) {
        Some(prefix)
    } else {
        None
    }
}

fn task_known_repo(t: &FlowTask) -> Option<&str> {
    t.source_repo
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| legacy_repo_prefix(&t.key, &t.group))
}

fn md_known_repo(md: &OpenSpecTaskItem) -> Option<&str> {
    md.source_repo
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| legacy_repo_prefix(&md.task_key, &md.group))
}

fn local_key_for_repo<'a>(key: &'a str, repo: Option<&str>) -> &'a str {
    if let Some(r) = repo {
        if let Some(rest) = key.strip_prefix(r).and_then(|s| s.strip_prefix(':')) {
            return rest;
        }
    }
    key
}

fn canonical_repo_key(repo: &str, key: &str) -> String {
    let local = local_key_for_repo(key, Some(repo));
    format!("{repo}:{local}")
}

pub(crate) fn merge_openspec_tasks_with_review_reservation(
    md_tasks: &[OpenSpecTaskItem],
    overlay: &mut FlowRuntimeOverlay,
    default_reviewer: Option<&str>,
    current_revision: u32,
    external_code_review: bool,
    mut reserve_review: impl FnMut(&str, Option<&str>) -> bool,
) -> MergeTasksOutcome {
    let redundant_repos = redundant_repo_names(Some(overlay));
    let mut old_pool: Vec<Option<(FlowTask, bool)>> = Vec::new();
    let mut old_by_key: HashMap<String, Vec<usize>> = HashMap::new();
    let mut old_by_repo_local: HashMap<(String, String), Vec<usize>> = HashMap::new();
    let mut old_by_repo_norm: HashMap<(String, String), Vec<usize>> = HashMap::new();
    let mut old_unscoped_by_norm: HashMap<String, Vec<usize>> = HashMap::new();
    let mut changed = false;
    let mut newly_intercepted = Vec::new();
    let mut revert_done_keys = Vec::new();
    for (t, was_parked) in overlay
        .tasks
        .drain(..)
        .map(|t| (t, false))
        .chain(overlay.parked_redundant_tasks.drain(..).map(|t| (t, true)))
    {
        if t.key.starts_with("STAGE-") {
            changed = true;
            continue;
        }
        let idx = old_pool.len();
        let norm = normalize_task_text(&t.title);
        let old_repo = task_known_repo(&t).map(str::to_string);
        if let Some(repo) = old_repo {
            let local_key = local_key_for_repo(&t.key, Some(repo.as_str())).to_string();
            old_by_repo_local
                .entry((repo.clone(), local_key))
                .or_default()
                .push(idx);
            old_by_repo_norm.entry((repo, norm)).or_default().push(idx);
        } else {
            old_unscoped_by_norm.entry(norm).or_default().push(idx);
        }
        old_by_key.entry(t.key.clone()).or_default().push(idx);
        old_pool.push(Some((t, was_parked)));
    }

    let md_exact_specs: Vec<(&str, Option<&str>)> = md_tasks
        .iter()
        .map(|m| (m.task_key.as_str(), md_known_repo(m)))
        .collect();
    let is_reserved_for_exact_md = |old: &FlowTask| -> bool {
        let old_repo = task_known_repo(old);
        md_exact_specs.iter().any(|(k, mr)| {
            *k == old.key.as_str() && (old_repo == *mr || old_repo.is_none() || mr.is_none())
        })
    };
    let mut active_key_remaps: HashMap<String, String> = HashMap::new();
    let mut parked_key_remaps: HashMap<String, String> = HashMap::new();
    let mut next_tasks = Vec::with_capacity(md_tasks.len());
    let now = now_unix_ts();

    for md in md_tasks {
        let md_repo = md_known_repo(md);
        let exact_idx = old_by_key.get(&md.task_key).and_then(|indices| {
            indices.iter().copied().find(|&idx| {
                old_pool[idx].as_ref().is_some_and(|(old, _)| {
                    let old_repo = task_known_repo(old);
                    old_repo == md_repo || old_repo.is_none() || md_repo.is_none()
                })
            })
        });
        let matched = exact_idx.and_then(|idx| old_pool[idx].take()).or_else(|| {
            let norm = normalize_task_text(&md.text);
            let candidate_idx = if let Some(repo) = md_repo {
                let local_key = local_key_for_repo(&md.task_key, Some(repo)).to_string();
                old_by_repo_local
                    .get(&(repo.to_string(), local_key))
                    .and_then(|indices| {
                        indices.iter().copied().find(|&idx| {
                            old_pool[idx]
                                .as_ref()
                                .is_some_and(|(old, _)| !is_reserved_for_exact_md(old))
                        })
                    })
                    .or_else(|| {
                        old_by_repo_norm
                            .get(&(repo.to_string(), norm))
                            .and_then(|indices| {
                                indices.iter().copied().find(|&idx| {
                                    old_pool[idx]
                                        .as_ref()
                                        .is_some_and(|(old, _)| !is_reserved_for_exact_md(old))
                                })
                            })
                    })
            } else {
                old_unscoped_by_norm.get(&norm).and_then(|indices| {
                    indices.iter().copied().find(|&idx| {
                        old_pool[idx]
                            .as_ref()
                            .is_some_and(|(old, _)| !is_reserved_for_exact_md(old))
                    })
                })
            };
            candidate_idx.and_then(|idx| old_pool[idx].take())
        });

        let mut task = if let Some((mut prev, was_parked)) = matched {
            if was_parked {
                changed = true;
            }
            if prev.key != md.task_key {
                if was_parked {
                    parked_key_remaps.insert(prev.key.clone(), md.task_key.clone());
                } else {
                    active_key_remaps.insert(prev.key.clone(), md.task_key.clone());
                }
            }
            let key_or_title_changed = prev.key != md.task_key || prev.title != md.text;
            let group_changed = prev.group != md.group;
            let is_in_flight = matches!(
                prev.status,
                SwarmTaskStatus::Doing | SwarmTaskStatus::Review
            );
            if key_or_title_changed {
                if prev.review_dispatch_state != ReviewDispatchState::Idle
                    || prev.active_review_dispatch_id.is_some()
                    || prev.review_batch_id.is_some()
                {
                    let keep_submitter = prev.status == SwarmTaskStatus::Review;
                    let prev_submitter = prev.review_submitter.clone();
                    let prev_at = prev.review_submitted_at_ms;
                    prev.clear_review_dispatch();
                    prev.reviewer = None;
                    if keep_submitter {
                        prev.review_submitter = prev_submitter;
                        prev.review_submitted_at_ms = prev_at;
                    }
                }
                prev.key = md.task_key.clone();
                prev.group = md.group.clone();
                prev.title = md.text.clone();
                changed = true;
            } else if group_changed && !is_in_flight {
                // 非在途任务（Todo/Done）静默刷新最新稳态分组，绝不清空既有审查派发或 reviewer
                prev.group = md.group.clone();
                changed = true;
            }
            // 在途任务（Doing/Review）仅分组移动时保留原运行态 group 且绝不清零审查状态
            if prev.source_repo != md.source_repo {
                prev.source_repo = md.source_repo.clone();
                changed = true;
            }
            let is_manual = is_manual_acceptance_task(&prev);
            if is_manual && prev.reviewer.is_some() {
                prev.reviewer = None;
                prev.clear_review_dispatch();
                changed = true;
            }
            if is_manual
                && prev.status == SwarmTaskStatus::Doing
                && prev
                    .assignee
                    .as_deref()
                    .is_some_and(|a| !a.trim().is_empty() && !is_human_actor(a))
            {
                prev.status = SwarmTaskStatus::Todo;
                prev.assignee = None;
                prev.reviewer = None;
                prev.clear_review_dispatch();
                prev.stop_hook_hint = false;
                prev.updated_at = now;
                changed = true;
            }
            if md.done && prev.status != SwarmTaskStatus::Done {
                let clean_assignee = prev
                    .assignee
                    .as_deref()
                    .map(|a| a.trim().trim_start_matches('@'))
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let clean_prev_reviewer = prev
                    .reviewer
                    .as_deref()
                    .map(|r| r.trim().trim_start_matches('@'))
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let authors = persisted_review_authors(&prev);
                let reviewer_conflict = !is_manual
                    && clean_prev_reviewer
                        .as_deref()
                        .is_some_and(|r| authors.contains(r));
                let clean_default_rev = default_reviewer
                    .map(|r| r.trim().trim_start_matches('@'))
                    .filter(|s| !s.is_empty());
                let effective_rev = if is_manual {
                    None
                } else {
                    clean_prev_reviewer
                        .as_deref()
                        .filter(|_| !reviewer_conflict)
                        .or(clean_default_rev)
                };
                let independent_rev = effective_rev
                    .filter(|r| clean_assignee.as_deref() != Some(*r) && !authors.contains(*r));
                let has_review_gate =
                    !is_manual && (external_code_review || independent_rev.is_some());
                if has_review_gate
                    && prev.status != SwarmTaskStatus::Review
                    && external_code_review
                    && !reserve_review(
                        &prev.key,
                        clean_prev_reviewer
                            .as_deref()
                            .filter(|_| !reviewer_conflict),
                    )
                {
                    revert_done_keys.push(prev.key.clone());
                    next_tasks.push(prev);
                    continue;
                }
                if reviewer_conflict {
                    let prev_submitter = prev.review_submitter.clone();
                    let prev_at = prev.review_submitted_at_ms;
                    prev.reviewer = None;
                    prev.clear_review_dispatch();
                    prev.review_submitter = prev_submitter;
                    prev.review_submitted_at_ms = prev_at;
                    changed = true;
                }
                if !is_manual && prev.status == SwarmTaskStatus::Review && has_review_gate {
                    if prev.stop_hook_hint {
                        prev.stop_hook_hint = false;
                        changed = true;
                    }
                    revert_done_keys.push(prev.key.clone());
                } else if has_review_gate {
                    prev.status = SwarmTaskStatus::Review;
                    prev.reviewer = None;
                    prev.clear_review_dispatch();
                    prev.stop_hook_hint = false;
                    prev.updated_at = now;
                    prev.history.push(FlowTaskEvent {
                        timestamp: now,
                        actor: "tasks.md".to_string(),
                        kind: "md_checked_pending_review".to_string(),
                        note: "检测到 tasks.md 已勾选，等待独立审查确认".to_string(),
                    });
                    newly_intercepted.push(prev.key.clone());
                    revert_done_keys.push(prev.key.clone());
                    changed = true;
                } else {
                    prev.status = SwarmTaskStatus::Done;
                    prev.clear_review_dispatch();
                    prev.stop_hook_hint = false;
                    prev.updated_at = now;
                    changed = true;
                }
            } else if !md.done && prev.status == SwarmTaskStatus::Done {
                prev.status = SwarmTaskStatus::Todo;
                prev.clear_review_dispatch();
                prev.updated_at = now;
                changed = true;
            }
            prev
        } else {
            changed = true;
            let mut t = FlowTask {
                key: md.task_key.clone(),
                group: md.group.clone(),
                title: md.text.clone(),
                status: if md.done {
                    SwarmTaskStatus::Done
                } else {
                    SwarmTaskStatus::Todo
                },
                assignee: None,
                reviewer: None,
                depends_on: Vec::new(),
                note: String::new(),
                review_rounds: 0,
                updated_at: now,
                history: Vec::new(),
                stop_hook_hint: false,
                revision: current_revision.max(1),
                stale: false,
                findings: Vec::new(),
                escalated: false,
                review_delivered: false,
                review_dispatch_state: Default::default(),
                active_review_dispatch_id: None,
                review_batch_id: None,
                review_dispatch_actor: None,
                review_dispatch_note: String::new(),
                submitted_files: Vec::new(),
                submitted_commits: Vec::new(),
                base_head_commits: HashMap::new(),
                source_repo: md.source_repo.clone(),
                active_wave_dispatch_id: None,
                active_escalation_reset_dispatch_id: None,
                authorized_max_review_rounds: None,
                active_batch_id: None,
                review_submitter: None,
                review_submitted_at_ms: None,
                pending_rework_dispatch: None,
            };
            if !is_manual_acceptance_task(&t)
                && !persisted_review_authors(&t).is_empty()
                && let Some(rev) = default_reviewer
                    .map(|r| r.trim().trim_start_matches('@'))
                    .filter(|s| !s.is_empty())
                && !persisted_review_authors(&t).contains(rev)
            {
                t.reviewer = Some(rev.to_string());
            }
            t
        };
        if task.reviewer.is_none()
            && !(task.status == SwarmTaskStatus::Review && !task.review_delivered)
            && !is_manual_acceptance_task(&task)
            && !persisted_review_authors(&task).is_empty()
            && let Some(rev) = default_reviewer
                .map(|r| r.trim().trim_start_matches('@'))
                .filter(|s| !s.is_empty())
            && !persisted_review_authors(&task).contains(rev)
        {
            task.reviewer = Some(rev.to_string());
            changed = true;
        }
        next_tasks.push(task);
    }

    // 先暂存因业务仓标记冗余而暂时排除的任务，并统一规范化为带仓键（"{repo}:{local}"），
    // 确保暂存任务与当前单有效仓裸键永不碰撞，同时把对应的旧键映射汇入重映射表。
    let mut next_parked_redundant_tasks = Vec::new();
    for (mut rem, was_parked) in old_pool.into_iter().flatten() {
        if let Some(repo) = task_known_repo(&rem).map(str::to_string)
            && redundant_repos.contains(repo.as_str())
        {
            if !was_parked {
                changed = true;
            }
            if rem.source_repo.is_none() {
                rem.source_repo = Some(repo.clone());
                changed = true;
            }
            let canonical_key = canonical_repo_key(&repo, &rem.key);
            if rem.key != canonical_key {
                if was_parked {
                    parked_key_remaps.insert(rem.key.clone(), canonical_key.clone());
                } else {
                    active_key_remaps.insert(rem.key.clone(), canonical_key.clone());
                }
                rem.key = canonical_key;
                changed = true;
            }
            next_parked_redundant_tasks.push(rem);
        } else {
            changed = true;
        }
    }

    if !active_key_remaps.is_empty() || !parked_key_remaps.is_empty() {
        let lookup_remapped = |old_key: &str| -> Option<&str> {
            active_key_remaps
                .get(old_key)
                .or_else(|| parked_key_remaps.get(old_key))
                .map(String::as_str)
        };
        for task in next_tasks
            .iter_mut()
            .chain(next_parked_redundant_tasks.iter_mut())
        {
            if task.depends_on.is_empty() {
                continue;
            }
            let remapped = {
                let mut out = Vec::with_capacity(task.depends_on.len());
                let mut seen: HashSet<&str> = HashSet::new();
                for dep in &task.depends_on {
                    let mapped = lookup_remapped(dep.as_str()).unwrap_or(dep.as_str());
                    if mapped == task.key.as_str() {
                        continue;
                    }
                    if seen.insert(mapped) {
                        out.push(mapped.to_string());
                    }
                }
                out
            };
            if remapped != task.depends_on {
                task.depends_on = remapped;
                changed = true;
            }
        }
        for bug in &mut overlay.bugs {
            if let Some(mapped) = bug.fix_task_key.as_deref().and_then(lookup_remapped)
                && bug.fix_task_key.as_deref() != Some(mapped)
            {
                bug.fix_task_key = Some(mapped.to_string());
                changed = true;
            }
            if let Some(mapped) = bug.related_task.as_deref().and_then(lookup_remapped)
                && bug.related_task.as_deref() != Some(mapped)
            {
                bug.related_task = Some(mapped.to_string());
                changed = true;
            }
        }
    }
    overlay.parked_redundant_tasks = next_parked_redundant_tasks;
    overlay.tasks = next_tasks;
    MergeTasksOutcome {
        changed,
        newly_intercepted,
        revert_done_keys,
    }
}

/// 按 `task.depends_on` 声明顺序返回存在于 `tasks` 且尚未 `Done` 的前置依赖任务（按 `key` 去重；引用不存在的 key 不视为阻塞）
pub fn unfinished_task_dependencies<'a>(
    task: &FlowTask,
    tasks: &'a [FlowTask],
) -> Vec<&'a FlowTask> {
    if task.depends_on.is_empty() {
        return Vec::new();
    }
    let mut seen: HashSet<&str> = HashSet::new();
    let mut unfinished = Vec::new();
    for dep_key in &task.depends_on {
        if !seen.insert(dep_key.as_str()) {
            continue;
        }
        if let Some(dep) = tasks.iter().find(|t| t.key == *dep_key) {
            if dep.status != SwarmTaskStatus::Done {
                unfinished.push(dep);
            }
        }
    }
    unfinished
}

/// 将未完成前置依赖格式化为可读列表（如 `#13.1 (BUG-4, BUG-6)、#14.1`）
pub fn format_unfinished_dependencies(deps: &[&FlowTask], bugs: &[BugRecord]) -> String {
    deps.iter()
        .map(|dep| {
            let mut bug_ids: Vec<u32> = bugs
                .iter()
                .filter(|b| {
                    b.closed_at.is_none() && b.fix_task_key.as_deref() == Some(dep.key.as_str())
                })
                .map(|b| b.id)
                .collect();
            bug_ids.sort_unstable();
            bug_ids.dedup();
            if bug_ids.is_empty() {
                format!("#{}", dep.key)
            } else {
                let bug_list = bug_ids
                    .into_iter()
                    .map(|id| format!("BUG-{id}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("#{} ({bug_list})", dep.key)
            }
        })
        .collect::<Vec<_>>()
        .join("、")
}

/// 判断任务是否被未完成的前置依赖阻塞
pub fn is_task_blocked(task: &FlowTask, tasks: &[FlowTask]) -> bool {
    !unfinished_task_dependencies(task, tasks).is_empty()
}

/// 判断需求版本/内容与已同步技术方案是否发生漂移
/// 挑刺/方案当前版本（UI 与 hub 统一口径）
pub fn critic_version(overlay: &FlowRuntimeOverlay) -> u32 {
    overlay
        .design_synced_version
        .max(overlay.proposal_version)
        .max(overlay.proposal_baseline.as_ref().map_or(0, |b| b.version))
        .max(1)
}

pub fn is_proposal_design_drifted(overlay: &FlowRuntimeOverlay) -> bool {
    overlay.proposal_content_drifted
        || (overlay.proposal_version > 0
            && ((overlay.design_synced_version > 0
                && overlay.proposal_version > overlay.design_synced_version)
                || (overlay.design_synced_version == 0 && overlay.proposal_version > 1)))
}

/// 判断编排状态是否存在标脏任务或需求-方案版本漂移
pub fn has_stale_or_drifted_state(overlay: &FlowRuntimeOverlay) -> bool {
    overlay.tasks.iter().any(|t| t.stale) || is_proposal_design_drifted(overlay)
}

/// 判断任务是否为需人工验收的任务（统一委托 `arbiter_plugin::openspec::is_manual_acceptance_entry`，
/// 仅识别标题起始标签位与专属人工验收分组）
pub fn is_manual_acceptance_task(task: &FlowTask) -> bool {
    arbiter_plugin::openspec::is_manual_acceptance_entry(&task.group, &task.title)
}

/// 判断操作者是否为人工角色（`user` / `human`，兼容空白与 `@` 前缀）
pub fn is_human_actor(actor: &str) -> bool {
    matches!(actor.trim().trim_start_matches('@'), "user" | "human")
}

/// 查找下一个未阻塞的 Todo 任务（存在 stale 任务时阻断自动续派，排除 `[人工验收]` 任务，优先匹配同一实现者或未指派的任务）
pub fn unblocked_next_todo(tasks: &[FlowTask], preferred_assignee: Option<&str>) -> Option<String> {
    if tasks.iter().any(|t| t.stale) {
        return None;
    }
    if let Some(pref) = preferred_assignee
        && let Some(t) = tasks.iter().find(|t| {
            !t.stale
                && t.status == SwarmTaskStatus::Todo
                && !is_manual_acceptance_task(t)
                && !is_task_blocked(t, tasks)
                && t.assignee.as_deref() == Some(pref)
        })
    {
        return Some(t.key.clone());
    }
    tasks
        .iter()
        .find(|t| {
            !t.stale
                && t.status == SwarmTaskStatus::Todo
                && !is_manual_acceptance_task(t)
                && !is_task_blocked(t, tasks)
        })
        .map(|t| t.key.clone())
}

/// 收集因 `completed_keys` 完成而直接解锁的可并发 `Todo` 任务（排除 stale 与 `[人工验收]`，按 `tasks` 原顺序去重）
pub fn newly_unblocked_parallel_wave_todos(
    tasks: &[FlowTask],
    completed_keys: &[String],
) -> Vec<String> {
    if completed_keys.is_empty() || tasks.iter().any(|t| t.stale) {
        return Vec::new();
    }
    let completed: HashSet<&str> = completed_keys.iter().map(String::as_str).collect();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut out = Vec::new();
    for task in tasks {
        if task.stale
            || task.status != SwarmTaskStatus::Todo
            || is_manual_acceptance_task(task)
            || !task
                .depends_on
                .iter()
                .any(|dep| completed.contains(dep.as_str()))
            || is_task_blocked(task, tasks)
        {
            continue;
        }
        if seen.insert(task.key.as_str()) {
            out.push(task.key.clone());
        }
    }
    out
}

/// 检查任务是否已被其他终端认领或正在执行（防撞单）
pub fn check_claim_conflict(task: &FlowTask, claimant: &str) -> Option<String> {
    if task.status == SwarmTaskStatus::Doing
        && let Some(owner) = task.assignee.as_deref()
        && owner != claimant
    {
        return Some(format!("任务 #{} 正在由 @{owner} 实施中", task.key));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_md(key: &str, text: &str, done: bool) -> OpenSpecTaskItem {
        OpenSpecTaskItem {
            task_key: key.to_string(),
            group: "1. Core".to_string(),
            text: text.to_string(),
            done,
            line_idx: 0,
            source_repo: None,
        }
    }

    #[test]
    fn merge_respects_review_gate_and_dependency_blocking() {
        let mut overlay = FlowRuntimeOverlay::default();
        let md1 = vec![
            mk_md("1.1", "1.1 设计模型", false),
            mk_md("1.2", "1.2 实现接口", false),
        ];
        assert!(merge_openspec_tasks(&md1, &mut overlay, Some("reviewer-1")));
        assert_eq!(overlay.tasks.len(), 2);

        overlay.tasks[0].assignee = Some("coder-1".to_string());
        overlay.tasks[1].depends_on = vec!["1.1".to_string()];
        assert!(is_task_blocked(&overlay.tasks[1], &overlay.tasks));
        assert_eq!(
            unblocked_next_todo(&overlay.tasks, None).as_deref(),
            Some("1.1")
        );

        // 外部直接把 1.1 在 tasks.md 勾选：若有独立审查者且未审查，则拦截入 Review 队列
        let md2 = vec![
            mk_md("1.1", "1.1 设计模型", true),
            mk_md("1.2", "1.2 实现接口", false),
        ];
        merge_openspec_tasks(&md2, &mut overlay, Some("reviewer-1"));
        assert_eq!(overlay.tasks[0].status, SwarmTaskStatus::Review);

        // 模拟审查通过后置 Done，解锁 1.2
        overlay.tasks[0].status = SwarmTaskStatus::Done;
        assert!(!is_task_blocked(&overlay.tasks[1], &overlay.tasks));
        assert_eq!(
            unblocked_next_todo(&overlay.tasks, None).as_deref(),
            Some("1.2")
        );
    }

    #[test]
    fn claim_conflict_detects_other_claimant() {
        let doing_task = FlowTask {
            key: "1.1".to_string(),
            group: "g".to_string(),
            title: "t".to_string(),
            status: SwarmTaskStatus::Doing,
            assignee: Some("codex-1".to_string()),
            reviewer: None,
            depends_on: Vec::new(),
            note: String::new(),
            review_rounds: 0,
            updated_at: 0,
            history: Vec::new(),
            stop_hook_hint: false,
            revision: 1,
            stale: false,
            findings: Vec::new(),
            escalated: false,
            review_delivered: false,
            review_dispatch_state: Default::default(),
            active_review_dispatch_id: None,
            review_batch_id: None,
            review_dispatch_actor: None,
            review_dispatch_note: String::new(),
            submitted_files: Vec::new(),
            submitted_commits: Vec::new(),
            base_head_commits: HashMap::new(),
            source_repo: None,
            active_wave_dispatch_id: None,
            active_escalation_reset_dispatch_id: None,
            authorized_max_review_rounds: None,
            active_batch_id: None,
            review_submitter: None,
            review_submitted_at_ms: None,
            pending_rework_dispatch: None,
        };
        assert!(check_claim_conflict(&doing_task, "claude-1").is_some());
        assert!(check_claim_conflict(&doing_task, "codex-1").is_none());
    }

    #[test]
    fn merge_discards_legacy_stage_virtual_tasks() {
        let mut overlay = FlowRuntimeOverlay::default();
        overlay.tasks.push(FlowTask {
            key: "STAGE-proposal".to_string(),
            group: "方案阶段".to_string(),
            title: "生成 proposal".to_string(),
            status: SwarmTaskStatus::Doing,
            assignee: Some("agy-1".to_string()),
            reviewer: None,
            depends_on: Vec::new(),
            note: String::new(),
            review_rounds: 0,
            updated_at: 0,
            history: Vec::new(),
            stop_hook_hint: false,
            revision: 1,
            stale: false,
            findings: Vec::new(),
            escalated: false,
            review_delivered: false,
            review_dispatch_state: Default::default(),
            active_review_dispatch_id: None,
            review_batch_id: None,
            review_dispatch_actor: None,
            review_dispatch_note: String::new(),
            submitted_files: Vec::new(),
            submitted_commits: Vec::new(),
            base_head_commits: HashMap::new(),
            source_repo: None,
            active_wave_dispatch_id: None,
            active_escalation_reset_dispatch_id: None,
            authorized_max_review_rounds: None,
            active_batch_id: None,
            review_submitter: None,
            review_submitted_at_ms: None,
            pending_rework_dispatch: None,
        });
        overlay.tasks.push(FlowTask {
            key: "STAGE-critic".to_string(),
            group: "方案阶段".to_string(),
            title: "方案挑刺".to_string(),
            status: SwarmTaskStatus::Doing,
            assignee: Some("agy-2".to_string()),
            reviewer: None,
            depends_on: Vec::new(),
            note: String::new(),
            review_rounds: 0,
            updated_at: 0,
            history: Vec::new(),
            stop_hook_hint: false,
            revision: 1,
            stale: false,
            findings: Vec::new(),
            escalated: false,
            review_delivered: false,
            review_dispatch_state: Default::default(),
            active_review_dispatch_id: None,
            review_batch_id: None,
            review_dispatch_actor: None,
            review_dispatch_note: String::new(),
            submitted_files: Vec::new(),
            submitted_commits: Vec::new(),
            base_head_commits: HashMap::new(),
            source_repo: None,
            active_wave_dispatch_id: None,
            active_escalation_reset_dispatch_id: None,
            authorized_max_review_rounds: None,
            active_batch_id: None,
            review_submitter: None,
            review_submitted_at_ms: None,
            pending_rework_dispatch: None,
        });

        let md = vec![mk_md("1.1", "1.1 真实任务", false)];
        assert!(merge_openspec_tasks(&md, &mut overlay, None));
        assert_eq!(overlay.tasks.len(), 1);
        assert_eq!(overlay.tasks[0].key, "1.1");

        // 再次同步无真实变化时 changed 应为 false，且确保无 STAGE-* 残留
        assert!(!merge_openspec_tasks(&md, &mut overlay, None));
        assert!(!overlay.tasks.iter().any(|t| t.key.starts_with("STAGE-")));

        // 仅含 STAGE-* 而 md 为空时也应清洗并标记 changed = true
        overlay.tasks.push(FlowTask {
            key: "STAGE-plan_bundle".to_string(),
            group: "方案阶段".to_string(),
            title: "全套方案".to_string(),
            status: SwarmTaskStatus::Doing,
            assignee: None,
            reviewer: None,
            depends_on: Vec::new(),
            note: String::new(),
            review_rounds: 0,
            updated_at: 0,
            history: Vec::new(),
            stop_hook_hint: false,
            revision: 1,
            stale: false,
            findings: Vec::new(),
            escalated: false,
            review_delivered: false,
            review_dispatch_state: Default::default(),
            active_review_dispatch_id: None,
            review_batch_id: None,
            review_dispatch_actor: None,
            review_dispatch_note: String::new(),
            submitted_files: Vec::new(),
            submitted_commits: Vec::new(),
            base_head_commits: HashMap::new(),
            source_repo: None,
            active_wave_dispatch_id: None,
            active_escalation_reset_dispatch_id: None,
            authorized_max_review_rounds: None,
            active_batch_id: None,
            review_submitter: None,
            review_submitted_at_ms: None,
            pending_rework_dispatch: None,
        });
        assert!(merge_openspec_tasks(&[], &mut overlay, None));
        assert!(overlay.tasks.is_empty());
    }

    #[test]
    fn legacy_json_deserializes_with_defaults() {
        let legacy_overlay = r#"{
            "next_scratch_id": 4,
            "tasks": [],
            "checks": [],
            "next_check_id": 2
        }"#;
        let overlay: FlowRuntimeOverlay = serde_json::from_str(legacy_overlay).unwrap();
        assert_eq!(overlay.next_scratch_id, 4);
        assert_eq!(overlay.next_check_id, 2);
        assert_eq!(overlay.proposal_version, 0);
        assert_eq!(overlay.design_synced_version, 0);
        assert!(overlay.proposal_baseline.is_none());
        assert!(!overlay.proposal_content_drifted);
        assert!(!overlay.design_sync_in_progress);
        assert!(overlay.last_drift_alert_sha256.is_none());
        assert!(overlay.stage_history.is_empty());
        assert!(overlay.design_critic_reviewed_version.is_none());
        assert!(!is_proposal_design_drifted(&overlay));
        assert!(!has_stale_or_drifted_state(&overlay));

        // 含 stage_history 与 design_critic_reviewed_version 的往返序列化校验
        let mut full_overlay = overlay.clone();
        full_overlay.design_critic_reviewed_version = Some(3);
        full_overlay.stage_history.push(StageFlowEvent {
            timestamp: 1700000100,
            stage: "design".to_string(),
            from_step: 3,
            to_step: 4,
            kind: StageFlowKind::StageDeliver,
            actor: "user".to_string(),
            note: "交付方案".to_string(),
            archive_source: None,
        });
        let raw = serde_json::to_string(&full_overlay).unwrap();
        assert!(raw.contains("\"stage_deliver\""));
        let decoded: FlowRuntimeOverlay = serde_json::from_str(&raw).unwrap();
        assert_eq!(decoded.design_critic_reviewed_version, Some(3));
        assert_eq!(decoded.stage_history.len(), 1);
        assert_eq!(decoded.stage_history[0].kind, StageFlowKind::StageDeliver);

        let legacy_amend = r#"{
            "revision": 2,
            "timestamp": 1700000000,
            "actor": "user",
            "reason": "补充校验"
        }"#;
        let amend: SpecAmendment = serde_json::from_str(legacy_amend).unwrap();
        assert_eq!(amend.revision, 2);
        assert!(!amend.only_proposal);
        assert_eq!(amend.proposal_version, 0);
    }

    #[test]
    fn merge_with_revision_and_stale_or_drift_blocks_auto_next_todo() {
        let mut overlay = FlowRuntimeOverlay::default();
        let md1 = vec![mk_md("1.1", "1.1 旧任务", false)];
        assert!(merge_openspec_tasks_with_revision(
            &md1,
            &mut overlay,
            None,
            1
        ));
        assert_eq!(overlay.tasks[0].revision, 1);

        let md2 = vec![
            mk_md("1.1", "1.1 旧任务", false),
            mk_md("1.2", "1.2 新增修订任务", false),
        ];
        assert!(merge_openspec_tasks_with_revision(
            &md2,
            &mut overlay,
            None,
            3
        ));
        assert_eq!(overlay.tasks[0].revision, 1);
        assert_eq!(overlay.tasks[1].revision, 3);

        // 存在 stale 任务时，unblocked_next_todo 与 has_stale_or_drifted_state 均阻断
        overlay.tasks[0].stale = true;
        assert!(has_stale_or_drifted_state(&overlay));
        assert_eq!(unblocked_next_todo(&overlay.tasks, None), None);

        // 清除 stale 后恢复，仅版本漂移时 is_proposal_design_drifted 为 true
        overlay.tasks[0].stale = false;
        assert_eq!(
            unblocked_next_todo(&overlay.tasks, None).as_deref(),
            Some("1.1")
        );
        overlay.proposal_version = 2;
        overlay.design_synced_version = 0;
        assert!(is_proposal_design_drifted(&overlay));
        assert!(has_stale_or_drifted_state(&overlay));

        overlay.design_synced_version = 1;
        assert!(is_proposal_design_drifted(&overlay));

        overlay.design_synced_version = 2;
        assert!(!is_proposal_design_drifted(&overlay));
        assert!(!has_stale_or_drifted_state(&overlay));

        // 即使版本号一致，proposal_content_drifted = true 也应触发漂移判定
        overlay.proposal_content_drifted = true;
        assert!(is_proposal_design_drifted(&overlay));
        assert!(has_stale_or_drifted_state(&overlay));
    }

    #[test]
    fn legacy_flow_config_and_overlay_repo_suggestions_compat() {
        let legacy_cfg = r#"{
            "mode": "spec_driven",
            "active_change": "demo-chg"
        }"#;
        let cfg: WorkspaceFlowConfig = serde_json::from_str(legacy_cfg).unwrap();
        assert!(cfg.auto_mount_missing_repos);
        assert!(WorkspaceFlowConfig::default().auto_mount_missing_repos);

        let legacy_overlay = r#"{
            "next_scratch_id": 1,
            "tasks": []
        }"#;
        let overlay: FlowRuntimeOverlay = serde_json::from_str(legacy_overlay).unwrap();
        assert!(overlay.repo_scope_suggestions.is_empty());

        let kebab_kind: RepoScopeSuggestionKind = serde_json::from_str("\"auto-mounted\"").unwrap();
        assert_eq!(kebab_kind, RepoScopeSuggestionKind::AutoMounted);
        let snake_kind: RepoScopeSuggestionKind = serde_json::from_str("\"auto_mounted\"").unwrap();
        assert_eq!(snake_kind, RepoScopeSuggestionKind::AutoMounted);

        let mut ov = overlay.clone();
        ov.repo_scope_suggestions.push(RepoScopeSuggestion {
            id: "s-1".to_string(),
            repo_name: "sub-b".to_string(),
            kind: RepoScopeSuggestionKind::AutoMounted,
            reason: "需要修改公共 DTO".to_string(),
            status: RepoScopeSuggestionStatus::Pending,
            paused_planning: false,
            source_agent: Some("agy-1".to_string()),
            created_at: 100,
            updated_at: 100,
        });
        let raw = serde_json::to_string(&ov).unwrap();
        let decoded: FlowRuntimeOverlay = serde_json::from_str(&raw).unwrap();
        assert_eq!(decoded.repo_scope_suggestions.len(), 1);
        assert_eq!(
            decoded.repo_scope_suggestions[0].kind,
            RepoScopeSuggestionKind::AutoMounted
        );
        assert_eq!(
            decoded.repo_scope_suggestions[0].status,
            RepoScopeSuggestionStatus::Pending
        );
    }

    #[test]
    fn stage_agent_routes_compat_and_global_persistence() {
        // 1. 旧 WorkspaceFlowConfig JSON（无 stage_agent_routes 字段）向后兼容反序列化
        let legacy_cfg = r#"{
            "mode": "spec_driven",
            "active_change": "demo-chg"
        }"#;
        let cfg: WorkspaceFlowConfig = serde_json::from_str(legacy_cfg).unwrap();
        assert!(cfg.stage_agent_routes.is_none());
        assert!(WorkspaceFlowConfig::default().stage_agent_routes.is_none());

        // 2. StageSlot / StageSessionPolicy / StageAgentRoutes 基本方法与部分字段反序列化
        assert_eq!(StageSlot::ALL.len(), 4);
        for slot in StageSlot::ALL {
            assert_eq!(StageSlot::from_tag(slot.as_tag()), Some(slot));
            assert!(!slot.label().is_empty());
        }
        assert_eq!(StageSlot::from_tag("CRITIC"), Some(StageSlot::Review));
        assert_eq!(StageSlot::from_tag("unknown"), None);

        let default_routes = StageAgentRoutes::default();
        assert!(default_routes.is_all_default());
        assert_eq!(
            default_routes.slot(StageSlot::Planning).session_policy,
            StageSessionPolicy::NewSession
        );

        let partial_routes: StageAgentRoutes = serde_json::from_str(
            r#"{
                "critic": { "provider_id": "codex", "session_policy": "reuse_phase" }
            }"#,
        )
        .unwrap();
        assert!(!partial_routes.is_all_default());
        assert_eq!(
            partial_routes
                .slot(StageSlot::Review)
                .provider_id
                .as_deref(),
            Some("codex")
        );
        assert_eq!(partial_routes.slot(StageSlot::Review).model, None);
        assert_eq!(
            partial_routes.slot(StageSlot::Review).session_policy,
            StageSessionPolicy::ReusePhase
        );
        assert_eq!(
            partial_routes.slot(StageSlot::Planning),
            &StageRouteSlot::default()
        );

        // 3. load_global_stage_agent_routes / save_global_stage_agent_routes 读写测试
        let temp_home =
            std::env::temp_dir().join(format!("arbiter-flow-test-{}", uuid::Uuid::new_v4()));
        assert_eq!(
            stage_agent_routes_path(&temp_home),
            temp_home.join("stage_agent_routes.json")
        );
        // 缺失时返回全默认
        assert!(load_global_stage_agent_routes(&temp_home).is_all_default());

        let mut routes = StageAgentRoutes::default();
        routes.slot_mut(StageSlot::Planning).provider_id = Some("agy".to_string());
        routes.slot_mut(StageSlot::Planning).model = Some("claude-opus-4-6".to_string());
        routes.slot_mut(StageSlot::Implement).session_policy = StageSessionPolicy::ReusePhase;

        save_global_stage_agent_routes(&temp_home, &routes).unwrap();
        let loaded = load_global_stage_agent_routes(&temp_home);
        assert_eq!(loaded, routes);

        let _ = std::fs::remove_dir_all(&temp_home);
    }

    #[test]
    fn legacy_v2_models_deserialize_with_defaults() {
        let legacy_overlay = r#"{
            "next_scratch_id": 2,
            "tasks": []
        }"#;
        let overlay: FlowRuntimeOverlay = serde_json::from_str(legacy_overlay).unwrap();
        assert_eq!(overlay.design_revision, 0);
        assert_eq!(overlay.design_docs_sha256, None);
        assert_eq!(overlay.tasks_synced_design_rev, 0);
        assert_eq!(overlay.design_critic_dispatched_design_rev, None);
        assert_eq!(overlay.design_critic_reviewed_design_rev, None);
        assert!(overlay.deliveries.is_empty());

        let legacy_verdict = r#"{
            "version": 3,
            "outcome": "pass",
            "at": 1700000000
        }"#;
        let verdict: CriticVerdict = serde_json::from_str(legacy_verdict).unwrap();
        assert_eq!(verdict.version, 3);
        assert_eq!(verdict.design_revision, 0);
        assert_eq!(verdict.outcome, CriticOutcome::Pass);

        let legacy_amend = r#"{
            "revision": 1,
            "timestamp": 1700000000,
            "actor": "user",
            "reason": "补充异常分支"
        }"#;
        let amend: SpecAmendment = serde_json::from_str(legacy_amend).unwrap();
        assert!(amend.source_bug_ids.is_empty());

        let legacy_bug = r#"{
            "id": 7,
            "title": "按钮无响应",
            "created_at": 1700000000,
            "doc_path": "bugs/BUG-7.md"
        }"#;
        let bug: BugRecord = serde_json::from_str(legacy_bug).unwrap();
        assert_eq!(bug.id, 7);
        assert_eq!(bug.req_change_source, None);
        assert_eq!(bug.req_change_status, None);
        assert_eq!(bug.req_external_note, None);
        assert_eq!(bug.linked_proposal_version, None);
        assert_eq!(bug.linked_amendment_rev, None);

        let minimal_delivery = r#"{
            "id": "deliv-1-1",
            "timestamp": 1700000010,
            "scope": "design",
            "repo_name": "arbiter"
        }"#;
        let delivery: DeliveryRecord = serde_json::from_str(minimal_delivery).unwrap();
        assert_eq!(delivery.proposal_version, 0);
        assert_eq!(delivery.design_revision, 0);
        assert_eq!(delivery.branch, "");
        assert_eq!(delivery.commit_sha, None);
        assert_eq!(delivery.commit_subject, "");
        assert!(delivery.files.is_empty());
        assert!(delivery.included_task_keys.is_empty());
        assert!(delivery.included_bug_ids.is_empty());
        assert!(!delivery.pushed);

        let src: BugReqChangeSource = serde_json::from_str("\"developer_amend\"").unwrap();
        assert_eq!(src, BugReqChangeSource::DeveloperAmend);
        let src2: BugReqChangeSource = serde_json::from_str("\"external_pm_update\"").unwrap();
        assert_eq!(src2, BugReqChangeSource::ExternalPmUpdate);

        let st1: BugReqChangeStatus = serde_json::from_str("\"local_amending\"").unwrap();
        assert_eq!(st1, BugReqChangeStatus::LocalAmending);
        let st2: BugReqChangeStatus = serde_json::from_str("\"external_pending\"").unwrap();
        assert_eq!(st2, BugReqChangeStatus::ExternalPending);
        let st3: BugReqChangeStatus = serde_json::from_str("\"proposal_synced\"").unwrap();
        assert_eq!(st3, BugReqChangeStatus::ProposalSynced);
    }

    #[test]
    fn bug_stage_covers_all_branches() {
        let mk_task = |key: &str, status: SwarmTaskStatus| FlowTask {
            key: key.to_string(),
            group: "1. Bug".to_string(),
            title: "修复缺陷".to_string(),
            status,
            assignee: None,
            reviewer: None,
            depends_on: Vec::new(),
            note: String::new(),
            review_rounds: 0,
            updated_at: 0,
            history: Vec::new(),
            stop_hook_hint: false,
            revision: 1,
            stale: false,
            findings: Vec::new(),
            escalated: false,
            review_delivered: false,
            review_dispatch_state: Default::default(),
            active_review_dispatch_id: None,
            review_batch_id: None,
            review_dispatch_actor: None,
            review_dispatch_note: String::new(),
            submitted_files: Vec::new(),
            submitted_commits: Vec::new(),
            base_head_commits: HashMap::new(),
            source_repo: None,
            active_wave_dispatch_id: None,
            active_escalation_reset_dispatch_id: None,
            authorized_max_review_rounds: None,
            active_batch_id: None,
            review_submitter: None,
            review_submitted_at_ms: None,
            pending_rework_dispatch: None,
        };
        let mk_bug = || BugRecord {
            id: 1,
            title: "demo".to_string(),
            severity: BugSeverity::P1,
            severity_manually_set: false,
            related_task: None,
            reporter: "tester".to_string(),
            created_at: 100,
            attachments: Vec::new(),
            doc_path: "bugs/BUG-1.md".to_string(),
            triage: None,
            revision_pending: false,
            revision_dispatched_at: None,
            fix_task_key: None,
            closed_at: None,
            close_reason: None,
            history: Vec::new(),
            req_change_source: None,
            req_change_status: None,
            req_external_note: None,
            linked_proposal_version: None,
            linked_amendment_rev: None,
            closed_by_direct_done: false,
            revision_baseline_design_rev: None,
            revision_baseline_design_sha256: None,
        };
        let mk_triage = |kind: BugKind, confirmed: bool| BugTriage {
            kind,
            suggested_severity: None,
            reason: "reason".to_string(),
            suggested_by: "agy-1".to_string(),
            confirmed,
            confirmed_at: confirmed.then_some(101),
        };

        let tasks = vec![
            mk_task("B-1", SwarmTaskStatus::Doing),
            mk_task("B-2", SwarmTaskStatus::Review),
        ];

        // 1. 已关闭（优先级最高）
        let mut bug = mk_bug();
        bug.closed_at = Some(200);
        assert_eq!(bug_stage(&bug, &tasks), "已关闭");

        // 2. 待归因（无 triage 或未确认）
        let bug = mk_bug();
        assert_eq!(bug_stage(&bug, &tasks), "待归因");
        let mut bug = mk_bug();
        bug.triage = Some(mk_triage(BugKind::Impl, false));
        assert_eq!(bug_stage(&bug, &tasks), "待归因");

        // 3. Impl：修复中 / 待验证
        let mut bug = mk_bug();
        bug.triage = Some(mk_triage(BugKind::Impl, true));
        bug.fix_task_key = Some("B-1".to_string());
        assert_eq!(bug_stage(&bug, &tasks), "修复中");
        bug.fix_task_key = Some("B-2".to_string());
        assert_eq!(bug_stage(&bug, &tasks), "待验证");

        // 4. Design：修订中
        let mut bug = mk_bug();
        bug.triage = Some(mk_triage(BugKind::Design, true));
        bug.revision_pending = true;
        assert_eq!(bug_stage(&bug, &tasks), "修订中");

        // 5. Requirement：待分流 / LocalAmending / ExternalPending / ProposalSynced
        let mut bug = mk_bug();
        bug.triage = Some(mk_triage(BugKind::Requirement, true));
        assert_eq!(bug_stage(&bug, &tasks), "待分流");

        bug.req_change_status = Some(BugReqChangeStatus::ExternalPending);
        assert_eq!(bug_stage(&bug, &tasks), "等产品改需求");

        bug.req_change_status = Some(BugReqChangeStatus::LocalAmending);
        assert_eq!(bug_stage(&bug, &tasks), "修订中");

        bug.req_change_status = Some(BugReqChangeStatus::ProposalSynced);
        bug.fix_task_key = None;
        bug.revision_pending = false;
        assert_eq!(bug_stage(&bug, &tasks), "修订中");

        bug.fix_task_key = Some("B-1".to_string());
        assert_eq!(bug_stage(&bug, &tasks), "修复中");

        bug.fix_task_key = Some("B-2".to_string());
        assert_eq!(bug_stage(&bug, &tasks), "待验证");

        bug.revision_pending = true;
        assert_eq!(bug_stage(&bug, &tasks), "修订中");
    }

    #[test]
    fn manual_acceptance_and_human_actor_helpers() {
        let mk_task = |key: &str, group: &str, title: &str| FlowTask {
            key: key.to_string(),
            group: group.to_string(),
            title: title.to_string(),
            status: SwarmTaskStatus::Todo,
            assignee: None,
            reviewer: None,
            depends_on: Vec::new(),
            note: String::new(),
            review_rounds: 0,
            updated_at: 0,
            history: Vec::new(),
            stop_hook_hint: false,
            revision: 1,
            stale: false,
            findings: Vec::new(),
            escalated: false,
            review_delivered: false,
            review_dispatch_state: Default::default(),
            active_review_dispatch_id: None,
            review_batch_id: None,
            review_dispatch_actor: None,
            review_dispatch_note: String::new(),
            submitted_files: Vec::new(),
            submitted_commits: Vec::new(),
            base_head_commits: HashMap::new(),
            source_repo: None,
            active_wave_dispatch_id: None,
            active_escalation_reset_dispatch_id: None,
            authorized_max_review_rounds: None,
            active_batch_id: None,
            review_submitter: None,
            review_submitted_at_ms: None,
            pending_rework_dispatch: None,
        };

        assert!(is_manual_acceptance_task(&mk_task(
            "1.1",
            "1. Core",
            "1.1 [人工验收] 冒烟验证"
        )));
        assert!(is_manual_acceptance_task(&mk_task(
            "1.2",
            "2. [人工验收] 发布前检查",
            "1.2 核对配置"
        )));
        assert!(!is_manual_acceptance_task(&mk_task(
            "1.3",
            "1. Core",
            "1.3 实现逻辑"
        )));

        assert!(is_human_actor("user"));
        assert!(is_human_actor("@user"));
        assert!(is_human_actor(" human "));
        assert!(is_human_actor("@human"));
        assert!(!is_human_actor("agy-1"));
        assert!(!is_human_actor("@codex-2"));
        assert!(!is_human_actor(""));
    }

    #[test]
    fn unblocked_next_todo_excludes_manual_acceptance_tasks() {
        let mk_task =
            |key: &str, group: &str, title: &str, assignee: Option<&str>, deps: Vec<&str>| {
                FlowTask {
                    key: key.to_string(),
                    group: group.to_string(),
                    title: title.to_string(),
                    status: SwarmTaskStatus::Todo,
                    assignee: assignee.map(str::to_string),
                    reviewer: None,
                    depends_on: deps.into_iter().map(str::to_string).collect(),
                    note: String::new(),
                    review_rounds: 0,
                    updated_at: 0,
                    history: Vec::new(),
                    stop_hook_hint: false,
                    revision: 1,
                    stale: false,
                    findings: Vec::new(),
                    escalated: false,
                    review_delivered: false,
                    review_dispatch_state: Default::default(),
                    active_review_dispatch_id: None,
                    review_batch_id: None,
                    review_dispatch_actor: None,
                    review_dispatch_note: String::new(),
                    submitted_files: Vec::new(),
                    submitted_commits: Vec::new(),
                    base_head_commits: HashMap::new(),
                    source_repo: None,
                    active_wave_dispatch_id: None,
                    active_escalation_reset_dispatch_id: None,
                    authorized_max_review_rounds: None,
                    active_batch_id: None,
                    review_submitter: None,
                    review_submitted_at_ms: None,
                    pending_rework_dispatch: None,
                }
            };

        // 1. 前置就绪的 [人工验收] 任务应被跳过，选中后续自动任务；preferred_assignee 匹配 [人工验收] 时也不应选中
        let tasks = vec![
            mk_task(
                "1.1",
                "1. Core",
                "1.1 [人工验收] 人工核验",
                Some("agy-1"),
                vec![],
            ),
            mk_task("1.2", "1. Core", "1.2 自动实现", Some("agy-2"), vec![]),
        ];
        assert_eq!(
            unblocked_next_todo(&tasks, Some("agy-1")).as_deref(),
            Some("1.2")
        );
        assert_eq!(unblocked_next_todo(&tasks, None).as_deref(), Some("1.2"));

        // 2. 仅剩 [人工验收] 任务时返回 None
        let only_manual = vec![
            mk_task(
                "2.1",
                "2. [人工验收]",
                "2.1 核对页面",
                Some("agy-1"),
                vec![],
            ),
            mk_task("2.2", "1. Core", "2.2 [人工验收] 回归", None, vec![]),
        ];
        assert_eq!(unblocked_next_todo(&only_manual, Some("agy-1")), None);
        assert_eq!(unblocked_next_todo(&only_manual, None), None);

        // 3. [人工验收] 任务未 Done 且作为前置依赖阻塞后续任务时返回 None
        let blocked_by_manual = vec![
            mk_task(
                "3.1",
                "1. Core",
                "3.1 [人工验收] 确认上线条件",
                None,
                vec![],
            ),
            mk_task(
                "3.2",
                "1. Core",
                "3.2 自动后续任务",
                Some("agy-1"),
                vec!["3.1"],
            ),
        ];
        assert_eq!(unblocked_next_todo(&blocked_by_manual, Some("agy-1")), None);
        assert_eq!(unblocked_next_todo(&blocked_by_manual, None), None);
    }

    #[test]
    fn v3_flow_config_and_overlay_deserialize_with_safe_defaults() {
        let cfg: WorkspaceFlowConfig = serde_json::from_str("{}").unwrap();
        assert!(cfg.auto_critic_replan);
        assert!(cfg.external_code_review);
        let explicit_off: WorkspaceFlowConfig =
            serde_json::from_str(r#"{"external_code_review":false}"#).unwrap();
        assert!(!explicit_off.external_code_review);

        let overlay: FlowRuntimeOverlay = serde_json::from_str("{}").unwrap();
        assert_eq!(overlay.auto_critic_last_key, None);
        assert_eq!(overlay.auto_replan_last_key, None);
        assert_eq!(overlay.auto_critic_replan_rounds, 0);
        assert_eq!(overlay.pending_auto_critic_key, None);

        let task: FlowTask = serde_json::from_str(r#"{"key":"1.1","title":"demo"}"#).unwrap();
        assert!(!task.review_delivered);

        let tag = code_review_phase_tag("change-a");
        assert_eq!(tag, "code_review:change-a");
        assert!(is_code_review_phase_tag(Some(&tag), "change-a"));
        assert!(!is_code_review_phase_tag(Some(&tag), "change-b"));
        assert!(!is_code_review_phase_tag(Some("critic"), "change-a"));
        assert_eq!(StageSlot::from_tag(&tag), Some(StageSlot::Review));
    }

    #[test]
    fn merge_openspec_tasks_clears_manual_reviewer_and_marks_checked_done() {
        let mut overlay = FlowRuntimeOverlay::default();
        let md_init = vec![
            mk_md("1.1", "1.1 [人工验收] 人工验证", false),
            mk_md("1.2", "1.2 研发任务", false),
        ];
        // 无持久化作者记录时遵守 Fail-Closed 防自审，不自动写入 default_reviewer
        assert!(merge_openspec_tasks(&md_init, &mut overlay, Some("rev-1")));
        let t1 = overlay.tasks.iter().find(|t| t.key == "1.1").unwrap();
        let t2 = overlay.tasks.iter().find(|t| t.key == "1.2").unwrap();
        assert_eq!(t1.reviewer, None);
        assert_eq!(t2.reviewer, None);

        // 为 1.2 记录非审查人作者后，再合并应为普通任务写入 default_reviewer，人工任务仍清空
        overlay.tasks[1].assignee = Some("coder-1".to_string());
        assert!(merge_openspec_tasks(&md_init, &mut overlay, Some("rev-1")));
        assert_eq!(overlay.tasks[0].reviewer, None);
        assert_eq!(overlay.tasks[1].reviewer.as_deref(), Some("rev-1"));

        // 即使历史任务曾带脏 reviewer，人工验收勾选 [x] 时也直接 Done 且清除 reviewer
        overlay.tasks[0].reviewer = Some("dirty-rev".to_string());
        let md_checked = vec![
            mk_md("1.1", "1.1 [人工验收] 人工验证", true),
            mk_md("1.2", "1.2 研发任务", true),
        ];
        assert!(merge_openspec_tasks(&md_checked, &mut overlay, None));
        assert_eq!(overlay.tasks[0].status, SwarmTaskStatus::Done);
        assert_eq!(overlay.tasks[0].reviewer, None);
        assert_eq!(overlay.tasks[1].status, SwarmTaskStatus::Review);
    }

    #[test]
    fn validate_snapshot_deserializes_legacy_json_without_docs_sha256() {
        let legacy_json =
            r#"{"ok":true,"report":"ok","fingerprint":12345,"at":1700000000,"source":"ui"}"#;
        let snap: ValidateSnapshot = serde_json::from_str(legacy_json).unwrap();
        assert!(snap.ok);
        assert_eq!(snap.fingerprint, 12345);
        assert_eq!(snap.docs_sha256, None);

        let with_sha_json = r#"{"ok":false,"report":"err","fingerprint":99,"docs_sha256":"abc123","at":1700000001,"source":"ctl"}"#;
        let snap2: ValidateSnapshot = serde_json::from_str(with_sha_json).unwrap();
        assert!(!snap2.ok);
        assert_eq!(snap2.docs_sha256.as_deref(), Some("abc123"));
    }

    #[test]
    fn merge_openspec_tasks_ex_intercepts_rework_is_idempotent_and_resets_review_delivered() {
        let mut overlay = FlowRuntimeOverlay::default();
        let md_init = vec![
            mk_md("1.1", "1.1 返工任务", false),
            mk_md("1.2", "1.2 自审冲突任务", false),
            mk_md("1.3", "1.3 [人工验收] 手动确认", false),
        ];
        assert_eq!(
            merge_openspec_tasks_with_revision_ex(&md_init, &mut overlay, None, 2, false),
            MergeTasksOutcome {
                changed: true,
                newly_intercepted: vec![],
                revert_done_keys: vec![],
            }
        );
        overlay.tasks[0].status = SwarmTaskStatus::Doing;
        overlay.tasks[0].assignee = Some("@impl-1".to_string());
        overlay.tasks[0].review_rounds = 2;
        overlay.tasks[0].review_delivered = true;
        overlay.tasks[1].status = SwarmTaskStatus::Doing;
        overlay.tasks[1].assignee = Some("@rev-1".to_string());
        overlay.tasks[1].review_delivered = true;

        // 1. 返工轮 (review_rounds >= 1) 勾选 [x] 存在合规独立审查人 rev-1 时拦截进 Review；
        //    与 assignee 冲突的 1.2 及人工验收 1.3 直达 Done 且清零 review_delivered
        let md_checked = vec![
            mk_md("1.1", "1.1 返工任务", true),
            mk_md("1.2", "1.2 自审冲突任务", true),
            mk_md("1.3", "1.3 [人工验收] 手动确认", true),
        ];
        let outcome = merge_openspec_tasks_with_revision_ex(
            &md_checked,
            &mut overlay,
            Some("rev-1"),
            2,
            false,
        );
        assert!(outcome.changed);
        assert_eq!(outcome.newly_intercepted, vec!["1.1".to_string()]);
        assert_eq!(outcome.revert_done_keys, vec!["1.1".to_string()]);
        assert_eq!(overlay.tasks[0].status, SwarmTaskStatus::Review);
        assert_eq!(overlay.tasks[0].reviewer, None);
        assert!(!overlay.tasks[0].review_delivered);
        assert_eq!(overlay.tasks[0].history.len(), 1);
        assert_eq!(
            overlay.tasks[0].history[0].kind,
            "md_checked_pending_review"
        );
        assert_eq!(overlay.tasks[1].status, SwarmTaskStatus::Done);
        assert!(!overlay.tasks[1].review_delivered);
        assert_eq!(overlay.tasks[2].status, SwarmTaskStatus::Done);
        assert_eq!(overlay.tasks[2].reviewer, None);

        // 2. 二次合并幂等：1.1 保持 Review 不穿透 Done、不重复追加事件、无变更返回 false，但仍纳入 revert_done_keys
        overlay.tasks[0].reviewer = Some("rev-1".to_string());
        overlay.tasks[0].review_delivered = true;
        overlay.tasks[0].active_review_dispatch_id = Some("x".into());
        let outcome_2 = merge_openspec_tasks_with_revision_ex(
            &md_checked,
            &mut overlay,
            Some("rev-1"),
            2,
            false,
        );
        assert!(!outcome_2.changed);
        assert!(outcome_2.newly_intercepted.is_empty());
        assert_eq!(outcome_2.revert_done_keys, vec!["1.1".to_string()]);
        assert_eq!(overlay.tasks[0].status, SwarmTaskStatus::Review);
        assert!(overlay.tasks[0].review_delivered);
        assert_eq!(overlay.tasks[0].history.len(), 1);

        // 3. Done -> Todo 回退分支同步清零 review_delivered
        overlay.tasks[1].review_delivered = true;
        let md_unchecked = vec![
            mk_md("1.1", "1.1 返工任务", true),
            mk_md("1.2", "1.2 自审冲突任务", false),
            mk_md("1.3", "1.3 [人工验收] 手动确认", true),
        ];
        let outcome_3 = merge_openspec_tasks_with_revision_ex(
            &md_unchecked,
            &mut overlay,
            Some("rev-1"),
            2,
            false,
        );
        assert!(outcome_3.changed);
        assert_eq!(overlay.tasks[1].status, SwarmTaskStatus::Todo);
        assert!(!overlay.tasks[1].review_delivered);
    }
}
