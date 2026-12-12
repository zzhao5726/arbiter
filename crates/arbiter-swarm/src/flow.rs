use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use arbiter_plugin::{OpenSpecTaskItem, normalize_task_text};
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

/// 推进节奏：默认半自动门禁，可选自动推进
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdvanceMode {
    #[default]
    Gate,
    Auto,
}

impl AdvanceMode {
    pub fn label(&self) -> &'static str {
        match self {
            AdvanceMode::Gate => "半自动门禁",
            AdvanceMode::Auto => "自动推进",
        }
    }
}

/// 三角色分工绑定（直接绑定工作区已有 AI 终端，支持多实现并发）
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoleBindings {
    #[serde(default)]
    pub planner: Option<String>,
    #[serde(default)]
    pub implementers: Vec<String>,
    #[serde(default)]
    pub reviewer: Option<String>,
}

/// 3 能力阶段槽位（白盒阶段协同路由）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageSlot {
    Planning,
    Critic,
    Implement,
}

impl StageSlot {
    pub const ALL: [StageSlot; 3] = [Self::Planning, Self::Critic, Self::Implement];

    pub fn as_tag(self) -> &'static str {
        match self {
            StageSlot::Planning => "planning",
            StageSlot::Critic => "critic",
            StageSlot::Implement => "implement",
        }
    }

    pub fn from_tag(tag: &str) -> Option<Self> {
        let tag = tag.trim();
        let slot = tag.split_once(':').map_or(tag, |(slot, _)| slot);
        match slot.to_ascii_lowercase().as_str() {
            "planning" => Some(Self::Planning),
            "critic" => Some(Self::Critic),
            "implement" => Some(Self::Implement),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            StageSlot::Planning => "规划",
            StageSlot::Critic => "挑刺审查",
            StageSlot::Implement => "实施",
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
    #[serde(default)]
    pub pre_compact_on_reuse: bool,
}

/// 3 能力槽位完整路由表
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct StageAgentRoutes {
    #[serde(default)]
    pub planning: StageRouteSlot,
    #[serde(default)]
    pub critic: StageRouteSlot,
    #[serde(default)]
    pub implement: StageRouteSlot,
}

impl StageAgentRoutes {
    pub fn slot(&self, slot: StageSlot) -> &StageRouteSlot {
        match slot {
            StageSlot::Planning => &self.planning,
            StageSlot::Critic => &self.critic,
            StageSlot::Implement => &self.implement,
        }
    }

    pub fn slot_mut(&mut self, slot: StageSlot) -> &mut StageRouteSlot {
        match slot {
            StageSlot::Planning => &mut self.planning,
            StageSlot::Critic => &mut self.critic,
            StageSlot::Implement => &mut self.implement,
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
    #[serde(default = "default_auto_critic_replan_max_rounds")]
    pub auto_critic_replan_max_rounds: u32,
}

impl Default for GlobalFlowDefaults {
    fn default() -> Self {
        Self {
            auto_critic_replan_max_rounds: default_auto_critic_replan_max_rounds(),
        }
    }
}

/// 返回全局工作流默认配置文件路径（`~/.arbiter/flow_defaults.json`）
pub fn flow_defaults_path(arbiter_home: &Path) -> PathBuf {
    arbiter_home.join("flow_defaults.json")
}

/// 读取全局工作流默认配置（文件缺失或损坏时回退默认值，并将轮次钳位至 `1..=10`）
pub fn load_global_flow_defaults(arbiter_home: &Path) -> GlobalFlowDefaults {
    let path = flow_defaults_path(arbiter_home);
    let mut defaults: GlobalFlowDefaults = std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    defaults.auto_critic_replan_max_rounds =
        clamp_auto_critic_replan_max_rounds(defaults.auto_critic_replan_max_rounds);
    defaults
}

/// 写入全局工作流默认配置（自动钳位至 `1..=10` 并创建父目录）
pub fn save_global_flow_defaults(
    arbiter_home: &Path,
    defaults: &GlobalFlowDefaults,
) -> anyhow::Result<()> {
    let normalized = GlobalFlowDefaults {
        auto_critic_replan_max_rounds: clamp_auto_critic_replan_max_rounds(
            defaults.auto_critic_replan_max_rounds,
        ),
    };
    let path = flow_defaults_path(arbiter_home);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(&normalized)?;
    std::fs::write(path, json)?;
    Ok(())
}

/// 读取全局挑刺阻塞自动回流默认上限（已钳位 `1..=10`）
pub fn global_auto_critic_replan_max_rounds(arbiter_home: &Path) -> u32 {
    load_global_flow_defaults(arbiter_home).auto_critic_replan_max_rounds
}

/// 保存全局挑刺阻塞自动回流默认上限（自动钳位 `1..=10`）
pub fn save_global_auto_critic_replan_max_rounds(
    arbiter_home: &Path,
    max_rounds: u32,
) -> anyhow::Result<()> {
    save_global_flow_defaults(
        arbiter_home,
        &GlobalFlowDefaults {
            auto_critic_replan_max_rounds: max_rounds,
        },
    )
}

/// 解析工作区生效的挑刺阻塞自动回流上限（工作区覆写优先，缺失时回退全局默认，并钳位 `1..=10`）
pub fn effective_auto_critic_replan_max_rounds(
    ws_cfg: &WorkspaceFlowConfig,
    global_default: u32,
) -> u32 {
    ws_cfg
        .auto_critic_replan_max_rounds
        .unwrap_or(global_default)
        .clamp(1, 10)
}

/// 协同队形预设
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamPreset {
    Solo,
    #[default]
    Dual,
    Triad,
}

impl TeamPreset {
    pub fn label(&self) -> &'static str {
        match self {
            TeamPreset::Solo => "单兵极速",
            TeamPreset::Dual => "双核互审",
            TeamPreset::Triad => "三权并行",
        }
    }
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
    #[serde(default)]
    pub advance_mode: AdvanceMode,
    #[serde(default)]
    pub role_bindings: RoleBindings,
    #[serde(default = "default_revision")]
    pub revision: u32,
    #[serde(default)]
    pub amendments: Vec<SpecAmendment>,
    #[serde(default)]
    pub change_id: Option<String>,
    #[serde(default)]
    pub team_preset: TeamPreset,
    #[serde(default)]
    pub design_critic_enabled: bool,
    #[serde(default = "default_max_auto_review_rounds")]
    pub max_auto_review_rounds: u32,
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
    /// 挑刺阻塞自动回流修订的工作区独立最大轮次覆写（`None` 表示跟随全局默认）
    #[serde(default)]
    pub auto_critic_replan_max_rounds: Option<u32>,
}

impl Default for WorkspaceFlowConfig {
    fn default() -> Self {
        Self {
            mode: FlowMode::default(),
            spec_root: None,
            store_id: None,
            active_change: None,
            advance_mode: AdvanceMode::default(),
            role_bindings: RoleBindings::default(),
            revision: 1,
            amendments: Vec::new(),
            change_id: None,
            team_preset: TeamPreset::default(),
            design_critic_enabled: false,
            max_auto_review_rounds: 2,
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

    Ok(Option::<DispatchId>::deserialize(deserializer)?.map(|id| match id {
        DispatchId::Text(value) => value,
        DispatchId::Legacy(value) => value.to_string(),
    }))
}

impl FlowTask {
    /// 退出或重置审查态时统一清零投递状态机（含旧 `review_delivered` 镜像）
    pub fn clear_review_dispatch(&mut self) {
        self.review_delivered = false;
        self.review_dispatch_state = ReviewDispatchState::Idle;
        self.active_review_dispatch_id = None;
        self.review_dispatch_actor = None;
        self.review_dispatch_note.clear();
    }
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
                || self.session_id.as_deref().is_some_and(|id| Some(id) == session_id))
    }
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
    pub design_docs_sha256: Option<String>,
    #[serde(default)]
    pub tasks_synced_design_rev: u32,
    #[serde(default)]
    pub proposal_baseline: Option<ProposalBaseline>,
    #[serde(default)]
    pub pending_amend_explore: Option<PendingAmendExplore>,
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
            design_docs_sha256: None,
            tasks_synced_design_rev: 0,
            proposal_baseline: None,
            pending_amend_explore: None,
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
        }
    }
}

/// 需求窗口专属阶段标签（与 `StageSlot::Planning` 的 `"planning"` 硬隔离）
pub const REQUIREMENT_PHASE_TAG: &str = "requirement";

/// 校验终端 `phase_tag` 是否为需求阶段会话
pub fn is_requirement_phase_tag(tag: Option<&str>) -> bool {
    tag.map(str::trim)
        .is_some_and(|t| t.eq_ignore_ascii_case(REQUIREMENT_PHASE_TAG))
}

/// 返回终端 `phase_tag` 的可读阶段名称（用于侧栏 Tooltip 等展示）
pub fn phase_tag_display_label(tag: Option<&str>) -> Option<&'static str> {
    let clean = tag.map(str::trim).filter(|s| !s.is_empty())?;
    let lower = clean.to_ascii_lowercase();
    if lower == REQUIREMENT_PHASE_TAG {
        Some("需求")
    } else if lower.starts_with(CODE_REVIEW_PHASE_PREFIX) {
        Some("代码审查")
    } else {
        match StageSlot::from_tag(&lower)? {
            StageSlot::Planning => Some("技术方案"),
            StageSlot::Critic => Some(StageSlot::Critic.label()),
            StageSlot::Implement => Some(StageSlot::Implement.label()),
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
        if is_requirement_phase_tag(Some(target)) {
            return is_requirement_phase_tag(Some(term_tag));
        }
        if let Some(target_slot) = StageSlot::from_tag(target) {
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
                    .split_once(" · ")
                    .map(|(p, _)| p)
                    .unwrap_or(title)
                    .trim()
            })
    } else {
        None
    };
    match prefix {
        Some(
            "需求孵化"
            | "需求提案"
            | "需求探索"
            | "影响探索"
            | "需求修订"
            | "修订提案"
            | "提案定稿"
            | "需求定稿",
        ) => {
            *phase_tag = Some(REQUIREMENT_PHASE_TAG.to_string());
        }
        Some(
            "方案规划"
            | "技术方案"
            | "增量重算"
            | "方案设计"
            | "方案修订"
            | "Bug 方案修订",
        ) => {
            *phase_tag = Some(StageSlot::Planning.as_tag().to_string());
        }
        _ => {
            *phase_tag = None;
        }
    }
    *phase_tag_migrated = true;
    true
}

/// 变更专属代码审查会话 `phase_tag` 前缀（与 `StageSlot` 严格隔离）
pub const CODE_REVIEW_PHASE_PREFIX: &str = "code_review:";

/// 生成指定变更键的专属代码审查终端标签 `code_review:<change_key>`
pub fn code_review_phase_tag(change_key: &str) -> String {
    format!("{CODE_REVIEW_PHASE_PREFIX}{}", change_key.trim())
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

pub fn now_unix_ts() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewDeliveryOutcome {
    Delivered,
    QueuedBackgroundSpawn,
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
        md_tasks, overlay, default_reviewer, current_revision, external_code_review, |_, _| true,
    )
}

pub(crate) fn merge_openspec_tasks_with_review_reservation(
    md_tasks: &[OpenSpecTaskItem],
    overlay: &mut FlowRuntimeOverlay,
    default_reviewer: Option<&str>,
    current_revision: u32,
    external_code_review: bool,
    mut reserve_review: impl FnMut(&str, Option<&str>) -> bool,
) -> MergeTasksOutcome {
    let mut old_by_key: HashMap<String, FlowTask> = HashMap::new();
    let mut old_by_norm: HashMap<String, String> = HashMap::new();
    let mut changed = false;
    let mut newly_intercepted = Vec::new();
    let mut revert_done_keys = Vec::new();
    for t in overlay.tasks.drain(..) {
        if t.key.starts_with("STAGE-") {
            changed = true;
            continue;
        }
        old_by_norm.insert(normalize_task_text(&t.title), t.key.clone());
        old_by_key.insert(t.key.clone(), t);
    }

    let mut next_tasks = Vec::with_capacity(md_tasks.len());
    let now = now_unix_ts();

    for md in md_tasks {
        let matched = old_by_key.remove(&md.task_key).or_else(|| {
            let norm = normalize_task_text(&md.text);
            old_by_norm.get(&norm).and_then(|k| old_by_key.remove(k))
        });

        let mut task = if let Some(mut prev) = matched {
            if prev.key != md.task_key || prev.group != md.group || prev.title != md.text {
                if prev.review_dispatch_state != ReviewDispatchState::Idle
                    || prev.active_review_dispatch_id.is_some()
                {
                    prev.clear_review_dispatch();
                    prev.reviewer = None;
                }
                changed = true;
            }
            prev.key = md.task_key.clone();
            prev.group = md.group.clone();
            prev.title = md.text.clone();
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
                let reviewer_conflict = !is_manual
                    && clean_assignee.is_some()
                    && clean_prev_reviewer == clean_assignee;
                let clean_default_rev = default_reviewer
                    .map(|r| r.trim().trim_start_matches('@'))
                    .filter(|s| !s.is_empty());
                let effective_rev = if is_manual {
                    None
                } else {
                    clean_prev_reviewer.as_deref().filter(|_| !reviewer_conflict)
                        .or(clean_default_rev)
                };
                let independent_rev =
                    effective_rev.filter(|r| clean_assignee.as_deref() != Some(*r));
                let has_review_gate =
                    !is_manual && (external_code_review || independent_rev.is_some());
                if has_review_gate && prev.status != SwarmTaskStatus::Review
                    && external_code_review
                    && !reserve_review(&prev.key, clean_prev_reviewer.as_deref().filter(|_| !reviewer_conflict))
                {
                    revert_done_keys.push(prev.key.clone());
                    next_tasks.push(prev);
                    continue;
                }
                if reviewer_conflict {
                    prev.reviewer = None;
                    prev.clear_review_dispatch();
                    changed = true;
                }
                if !is_manual && prev.status == SwarmTaskStatus::Review {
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
                review_dispatch_actor: None,
                review_dispatch_note: String::new(),
                submitted_files: Vec::new(),
                submitted_commits: Vec::new(),
                base_head_commits: HashMap::new(),
            };
            if !is_manual_acceptance_task(&t)
                && let Some(rev) = default_reviewer
                    .map(|r| r.trim().trim_start_matches('@'))
                    .filter(|s| !s.is_empty())
            {
                t.reviewer = Some(rev.to_string());
            }
            t
        };
        if task.reviewer.is_none()
            && !(task.status == SwarmTaskStatus::Review && !task.review_delivered)
            && !is_manual_acceptance_task(&task)
            && let Some(rev) = default_reviewer
                .map(|r| r.trim().trim_start_matches('@'))
                .filter(|s| !s.is_empty())
            && task
                .assignee
                .as_deref()
                .map(|a| a.trim().trim_start_matches('@'))
                != Some(rev)
        {
            task.reviewer = Some(rev.to_string());
        }
        next_tasks.push(task);
    }

    if !old_by_key.is_empty() {
        changed = true;
    }
    overlay.tasks = next_tasks;
    MergeTasksOutcome {
        changed,
        newly_intercepted,
        revert_done_keys,
    }
}

/// 判断任务是否被未完成的前置依赖阻塞
pub fn is_task_blocked(task: &FlowTask, tasks: &[FlowTask]) -> bool {
    if task.depends_on.is_empty() {
        return false;
    }
    task.depends_on.iter().any(|dep_key| {
        tasks
            .iter()
            .find(|t| t.key == *dep_key)
            .is_some_and(|dep| dep.status != SwarmTaskStatus::Done)
    })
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

fn contains_manual_tag(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("[人工")
        || lower.contains("【人工")
        || lower.contains("[手动")
        || lower.contains("【手动")
        || lower.contains("[manual")
}

/// 判断任务是否为需人工验收的任务（标题或分组包含 `[人工`/`【人工`/`[手动`/`【手动`/`[manual` 等标记，不区分大小写）
pub fn is_manual_acceptance_task(task: &FlowTask) -> bool {
    contains_manual_tag(&task.title) || contains_manual_tag(&task.group)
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

/// 按分工配置解析当前应承接某角色的存活终端（绑定终端存活优先，否则优雅回退到当前活跃 AI 终端）
pub fn resolve_effective_role_agent(
    bindings: &RoleBindings,
    role: &str,
    alive_agents: &[(String, String)],
    active_terminal: Option<&str>,
) -> Option<String> {
    let is_alive = |name: &str| alive_agents.iter().any(|(n, _)| n == name);

    let bound = match role {
        "planner" => bindings
            .planner
            .as_deref()
            .filter(|n| is_alive(n))
            .map(str::to_string),
        "implementer" => bindings.implementers.iter().find(|n| is_alive(n)).cloned(),
        "reviewer" => bindings
            .reviewer
            .as_deref()
            .filter(|n| is_alive(n))
            .map(str::to_string),
        _ => None,
    };
    if bound.is_some() {
        return bound;
    }

    if let Some(act) = active_terminal
        && alive_agents
            .iter()
            .any(|(n, pid)| n == act && pid != "shell")
    {
        return Some(act.to_string());
    }

    alive_agents
        .iter()
        .find(|(_, pid)| pid != "shell")
        .or_else(|| alive_agents.first())
        .map(|(n, _)| n.clone())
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
    fn role_resolution_and_claim_conflict() {
        let bindings = RoleBindings {
            planner: Some("agy-1".to_string()),
            implementers: vec!["codex-1".to_string()],
            reviewer: Some("dead-term".to_string()),
        };
        let alive = vec![
            ("agy-1".to_string(), "agy".to_string()),
            ("codex-1".to_string(), "codex".to_string()),
        ];
        assert_eq!(
            resolve_effective_role_agent(&bindings, "planner", &alive, Some("codex-1")).as_deref(),
            Some("agy-1")
        );
        // 绑定的 reviewer 已退出时，优雅回退到当前活跃 AI 终端
        assert_eq!(
            resolve_effective_role_agent(&bindings, "reviewer", &alive, Some("codex-1")).as_deref(),
            Some("codex-1")
        );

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
            review_dispatch_actor: None,
            review_dispatch_note: String::new(),
            submitted_files: Vec::new(),
            submitted_commits: Vec::new(),
            base_head_commits: HashMap::new(),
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
            review_dispatch_actor: None,
            review_dispatch_note: String::new(),
            submitted_files: Vec::new(),
            submitted_commits: Vec::new(),
            base_head_commits: HashMap::new(),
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
            review_dispatch_actor: None,
            review_dispatch_note: String::new(),
            submitted_files: Vec::new(),
            submitted_commits: Vec::new(),
            base_head_commits: HashMap::new(),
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
            review_dispatch_actor: None,
            review_dispatch_note: String::new(),
            submitted_files: Vec::new(),
            submitted_commits: Vec::new(),
            base_head_commits: HashMap::new(),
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
        assert_eq!(StageSlot::ALL.len(), 3);
        for slot in StageSlot::ALL {
            assert_eq!(StageSlot::from_tag(slot.as_tag()), Some(slot));
            assert!(!slot.label().is_empty());
        }
        assert_eq!(StageSlot::from_tag("CRITIC"), Some(StageSlot::Critic));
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
            partial_routes.slot(StageSlot::Critic).provider_id.as_deref(),
            Some("codex")
        );
        assert_eq!(partial_routes.slot(StageSlot::Critic).model, None);
        assert_eq!(
            partial_routes.slot(StageSlot::Critic).session_policy,
            StageSessionPolicy::ReusePhase
        );
        assert_eq!(
            partial_routes.slot(StageSlot::Planning),
            &StageRouteSlot::default()
        );

        // 3. load_global_stage_agent_routes / save_global_stage_agent_routes 读写测试
        let temp_home = std::env::temp_dir().join(format!(
            "arbiter-flow-test-{}",
            uuid::Uuid::new_v4()
        ));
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
            review_dispatch_actor: None,
            review_dispatch_note: String::new(),
            submitted_files: Vec::new(),
            submitted_commits: Vec::new(),
            base_head_commits: HashMap::new(),
        };
        let mk_bug = || BugRecord {
            id: 1,
            title: "demo".to_string(),
            severity: BugSeverity::P1,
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
        };
        let mk_triage = |kind: BugKind, confirmed: bool| BugTriage {
            kind,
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
            review_dispatch_actor: None,
            review_dispatch_note: String::new(),
            submitted_files: Vec::new(),
            submitted_commits: Vec::new(),
            base_head_commits: HashMap::new(),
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
                    review_dispatch_actor: None,
                    review_dispatch_note: String::new(),
                    submitted_files: Vec::new(),
                    submitted_commits: Vec::new(),
                    base_head_commits: HashMap::new(),
                }
            };

        // 1. 前置就绪的 [人工验收] 任务应被跳过，选中后续自动任务；preferred_assignee 匹配 [人工验收] 时也不应选中
        let tasks = vec![
            mk_task("1.1", "1. Core", "1.1 [人工验收] 人工核验", Some("agy-1"), vec![]),
            mk_task("1.2", "1. Core", "1.2 自动实现", Some("agy-2"), vec![]),
        ];
        assert_eq!(
            unblocked_next_todo(&tasks, Some("agy-1")).as_deref(),
            Some("1.2")
        );
        assert_eq!(unblocked_next_todo(&tasks, None).as_deref(), Some("1.2"));

        // 2. 仅剩 [人工验收] 任务时返回 None
        let only_manual = vec![
            mk_task("2.1", "2. [人工验收]", "2.1 核对页面", Some("agy-1"), vec![]),
            mk_task("2.2", "1. Core", "2.2 [人工验收] 回归", None, vec![]),
        ];
        assert_eq!(unblocked_next_todo(&only_manual, Some("agy-1")), None);
        assert_eq!(unblocked_next_todo(&only_manual, None), None);

        // 3. [人工验收] 任务未 Done 且作为前置依赖阻塞后续任务时返回 None
        let blocked_by_manual = vec![
            mk_task("3.1", "1. Core", "3.1 [人工验收] 确认上线条件", None, vec![]),
            mk_task("3.2", "1. Core", "3.2 自动后续任务", Some("agy-1"), vec!["3.1"]),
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
        assert_eq!(StageSlot::from_tag(&tag), None);
    }

    #[test]
    fn merge_openspec_tasks_clears_manual_reviewer_and_marks_checked_done() {
        let mut overlay = FlowRuntimeOverlay::default();
        let md_init = vec![
            mk_md("1.1", "1.1 [人工验收] 人工验证", false),
            mk_md("1.2", "1.2 研发任务", false),
        ];
        assert!(merge_openspec_tasks(&md_init, &mut overlay, Some("rev-1")));
        let t1 = overlay.tasks.iter().find(|t| t.key == "1.1").unwrap();
        let t2 = overlay.tasks.iter().find(|t| t.key == "1.2").unwrap();
        assert_eq!(t1.reviewer, None);
        assert_eq!(t2.reviewer.as_deref(), Some("rev-1"));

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
        let legacy_json = r#"{"ok":true,"report":"ok","fingerprint":12345,"at":1700000000,"source":"ui"}"#;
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
        let outcome =
            merge_openspec_tasks_with_revision_ex(&md_checked, &mut overlay, Some("rev-1"), 2, false);
        assert!(outcome.changed);
        assert_eq!(outcome.newly_intercepted, vec!["1.1".to_string()]);
        assert_eq!(outcome.revert_done_keys, vec!["1.1".to_string()]);
        assert_eq!(overlay.tasks[0].status, SwarmTaskStatus::Review);
        assert_eq!(overlay.tasks[0].reviewer, None);
        assert!(!overlay.tasks[0].review_delivered);
        assert_eq!(overlay.tasks[0].history.len(), 1);
        assert_eq!(overlay.tasks[0].history[0].kind, "md_checked_pending_review");
        assert_eq!(overlay.tasks[1].status, SwarmTaskStatus::Done);
        assert!(!overlay.tasks[1].review_delivered);
        assert_eq!(overlay.tasks[2].status, SwarmTaskStatus::Done);
        assert_eq!(overlay.tasks[2].reviewer, None);

        // 2. 二次合并幂等：1.1 保持 Review 不穿透 Done、不重复追加事件、无变更返回 false，但仍纳入 revert_done_keys
        overlay.tasks[0].reviewer = Some("rev-1".to_string());
        overlay.tasks[0].review_delivered = true;
        overlay.tasks[0].active_review_dispatch_id = Some("x".into());
        let outcome_2 =
            merge_openspec_tasks_with_revision_ex(&md_checked, &mut overlay, Some("rev-1"), 2, false);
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
        let outcome_3 =
            merge_openspec_tasks_with_revision_ex(&md_unchecked, &mut overlay, Some("rev-1"), 2, false);
        assert!(outcome_3.changed);
        assert_eq!(overlay.tasks[1].status, SwarmTaskStatus::Todo);
        assert!(!overlay.tasks[1].review_delivered);
    }
}
