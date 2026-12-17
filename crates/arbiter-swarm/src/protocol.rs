use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Starting,
    Idle,
    Busy,
    WaitingApproval,
    Exited,
}

impl AgentState {
    pub fn label(&self) -> &'static str {
        match self {
            AgentState::Starting => "starting",
            AgentState::Idle => "idle",
            AgentState::Busy => "busy",
            AgentState::WaitingApproval => "waiting-approval",
            AgentState::Exited => "exited",
        }
    }

    pub fn from_str_lossy(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "starting" => Some(Self::Starting),
            "idle" => Some(Self::Idle),
            "busy" => Some(Self::Busy),
            "waiting_approval" | "waiting-approval" => Some(Self::WaitingApproval),
            "exited" => Some(Self::Exited),
            _ => None,
        }
    }
}

/// Multi-Agent 分工角色（决定终端系统指令、自动交接流转及 UI 标识）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRole {
    Lead,
    #[default]
    Coder,
    Reviewer,
    Worker,
}

impl AgentRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            AgentRole::Lead => "lead",
            AgentRole::Coder => "coder",
            AgentRole::Reviewer => "reviewer",
            AgentRole::Worker => "worker",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            AgentRole::Lead => "主控",
            AgentRole::Coder => "编码",
            AgentRole::Reviewer => "审查",
            AgentRole::Worker => "协作",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "lead" | "master" | "architect" | "orchestrator" => Self::Lead,
            "reviewer" | "review" | "qa" => Self::Reviewer,
            "worker" | "helper" => Self::Worker,
            _ => Self::Coder,
        }
    }

    pub fn duty_prompt(&self) -> &'static str {
        match self {
            AgentRole::Lead => {
                "【规则优先级】用户全局规则与仓库规则优先级高于 Arbiter 内置流程模板。\n你担任【主控架构师 (lead)】：负责拆解需求与方案设计，使用 `arbiter-ctl spec add \"任务\" [--group \"分组\"] [--to @实现] [--reviewer @审查]` 派单，并用 `arbiter-ctl spec status` 协调验收与需求变更（`arbiter-ctl spec amend`）。"
            }
            AgentRole::Coder => {
                "【规则优先级】用户全局规则与仓库规则优先级高于 Arbiter 内置流程模板。\n你担任【编码实现 (coder)】：负责认领并落实任务（`arbiter-ctl spec claim <task-key>`）；完成编译与静态校验（未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试）并通过 `arbiter-ctl spec submit <task-key> \"改动与校验摘要\"` 提交审查，或根据打回/重开意见修改。"
            }
            AgentRole::Reviewer => {
                static REVIEWER_PROMPT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
                REVIEWER_PROMPT
                    .get_or_init(|| {
                        format!(
                            "【规则优先级】用户全局规则与仓库规则优先级高于 Arbiter 内置流程模板。\n你担任【独立审查员 (reviewer)】：负责严格审核队友提交的改动（重点查逻辑漏洞、边界异常与跨仓回归），通过执行 `arbiter-ctl spec approve <task-key> \"通过结论\"`，打回执行 `arbiter-ctl spec reject <task-key> \"具体修改意见\"`。{}",
                            arbiter_plugin::CODE_REVIEW_SCOPE_GUARD
                        )
                    })
                    .as_str()
            }
            AgentRole::Worker => {
                "【规则优先级】用户全局规则与仓库规则优先级高于 Arbiter 内置流程模板。\n你担任【通用协作 (worker)】：与工作区内队友协同完成分配任务，用 `arbiter-ctl spec status` 查看需求与任务状态，按分工认领/提交/审查或通过 `arbiter-ctl send` 沟通。"
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwarmTaskStatus {
    #[default]
    Todo,
    Doing,
    Review,
    Done,
}

impl SwarmTaskStatus {
    pub fn label(&self) -> &'static str {
        match self {
            SwarmTaskStatus::Todo => "待办",
            SwarmTaskStatus::Doing => "进行中",
            SwarmTaskStatus::Review => "待审查",
            SwarmTaskStatus::Done => "已完成",
        }
    }

    pub fn from_str_lossy(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "todo" | "open" | "pending" => Some(Self::Todo),
            "doing" | "in_progress" | "wip" => Some(Self::Doing),
            "review" | "in_review" => Some(Self::Review),
            "done" | "completed" | "closed" => Some(Self::Done),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwarmTask {
    pub id: u32,
    pub title: String,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub reviewer: Option<String>,
    pub creator: String,
    #[serde(default)]
    pub status: SwarmTaskStatus,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerInfo {
    pub agent_name: String,
    #[serde(default)]
    pub display_title: String,
    #[serde(default)]
    pub role: String,
    pub provider_id: String,
    #[serde(default)]
    pub provider_name: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub phase_tag: Option<String>,
    pub state: AgentState,
    pub queued_messages: usize,
    pub waiting_user_cooldown: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcRequestEnvelope {
    pub workspace_id: Uuid,
    pub from_agent: String,
    #[serde(default)]
    pub auth_token: String,
    /// 终端私密令牌明文（`ARBITER_TERMINAL_TOKEN`），仅用于审批身份校验，不落盘、不对外展示
    #[serde(default)]
    pub caller_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_flavor: Option<String>,
    pub request: IpcRequest,
}

/// Hook 生命周期事件类型（用于主会话登记、子 Agent 追踪与主回合未完全空闲保活）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookLifecycleKind {
    RegisterMainConversation,
    SubagentStart,
    SubagentStop,
    MainTurnIncomplete,
}

/// `spec review-batch` 批次代码审查裁决中的单条打回明细
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecReviewBatchRejectItem {
    pub key: String,
    pub reason: String,
    #[serde(default)]
    pub findings: Vec<crate::flow::ReviewFinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum IpcRequest {
    Peers,
    Board,
    SetGoal {
        goal: String,
    },
    TaskAdd {
        title: String,
        #[serde(default)]
        assignee: Option<String>,
        #[serde(default)]
        reviewer: Option<String>,
        #[serde(default)]
        bug_id: Option<u32>,
    },
    TaskUpdate {
        id: u32,
        status: SwarmTaskStatus,
        #[serde(default)]
        note: Option<String>,
        /// 审查结论对应的轮次令牌（与任务 `active_review_dispatch_id` 同为字符串；`None` 或空串 Fail-Closed 拒收）
        #[serde(default, deserialize_with = "crate::flow::deserialize_review_dispatch_id")]
        review_dispatch_id: Option<String>,
    },
    Send {
        target: String,
        message: String,
    },
    Broadcast {
        message: String,
    },
    NotifyState {
        state: AgentState,
        /// SessionStart 静音就绪：仅 `Idle` 时有效，不触发完成通知；旧客户端缺省为 false
        #[serde(default)]
        silent: bool,
        /// Hook 上报的会话 ID（如 Antigravity `conversationId` / Claude `session_id`），旧客户端缺省为 None
        #[serde(default)]
        conversation_id: Option<String>,
        /// 是否表示真正的新主回合开始（如 UserPromptSubmit / 非子会话提交）；工具保活与旧客户端缺省为 false
        #[serde(default)]
        new_turn: bool,
    },
    NotifyHookEvent {
        kind: HookLifecycleKind,
        #[serde(default)]
        conversation_id: Option<String>,
        #[serde(default)]
        subagent_id: Option<String>,
    },
    RepoList,
    RepoAdd {
        repos: Vec<String>,
        base: Option<String>,
    },
    RepoRemove {
        repo: String,
        #[serde(default)]
        force: bool,
    },
    RepoSuggest {
        repo: String,
        kind: crate::flow::RepoScopeSuggestionKind,
        reason: String,
        #[serde(default)]
        paused_planning: bool,
    },
    RepoSuggestList,
    SpecStatus,
    SpecAdd {
        #[serde(default)]
        group: Option<String>,
        title: String,
        #[serde(default)]
        assignee: Option<String>,
        #[serde(default)]
        reviewer: Option<String>,
        #[serde(default)]
        depends_on: Vec<String>,
        #[serde(default)]
        bug_id: Option<u32>,
    },
    SpecClaim {
        key: String,
    },
    SpecSubmit {
        key: String,
        #[serde(default)]
        note: Option<String>,
        #[serde(default)]
        files: Vec<String>,
        #[serde(default)]
        commits: Vec<String>,
    },
    /// 极速模式下直接完成任务（严格互审模式下 Fail-Closed 拒绝并引导 `spec submit`）
    SpecDone {
        #[serde(alias = "task_key")]
        key: String,
        #[serde(default, alias = "summary")]
        note: Option<String>,
        #[serde(default)]
        files: Vec<String>,
        #[serde(default)]
        commits: Vec<String>,
    },
    SpecApprove {
        key: String,
        #[serde(default)]
        note: Option<String>,
        /// 审查结论对应的轮次令牌（与任务 `active_review_dispatch_id` 同为字符串；`None` 或空串 Fail-Closed 拒收）
        #[serde(default, deserialize_with = "crate::flow::deserialize_review_dispatch_id")]
        review_dispatch_id: Option<String>,
        /// 可选合并审查批次令牌（与 `review_dispatch_id` 双向兼容，支持批内单任务向后兼容审批）
        #[serde(default, deserialize_with = "crate::flow::deserialize_review_dispatch_id")]
        review_batch_id: Option<String>,
    },
    SpecReject {
        key: String,
        note: String,
        #[serde(default)]
        findings: Vec<crate::flow::ReviewFinding>,
        /// 审查结论对应的轮次令牌（与任务 `active_review_dispatch_id` 同为字符串；`None` 或空串 Fail-Closed 拒收）
        #[serde(default, deserialize_with = "crate::flow::deserialize_review_dispatch_id")]
        review_dispatch_id: Option<String>,
        /// 可选合并审查批次令牌（与 `review_dispatch_id` 双向兼容，支持批内单任务向后兼容打回）
        #[serde(default, deserialize_with = "crate::flow::deserialize_review_dispatch_id")]
        review_batch_id: Option<String>,
    },
    /// 合并代码审查批次混合裁决（两阶段 Fail-Closed：全部通过/打回项先校验后一次性落盘）
    SpecReviewBatch {
        #[serde(default, deserialize_with = "crate::flow::deserialize_review_dispatch_id")]
        review_batch_id: Option<String>,
        #[serde(default)]
        approve_all: bool,
        #[serde(default)]
        approves: Vec<String>,
        #[serde(default)]
        rejects: Vec<SpecReviewBatchRejectItem>,
        #[serde(default)]
        note: Option<String>,
        #[serde(default)]
        reviewer: Option<String>,
        #[serde(default)]
        change_key: Option<String>,
    },
    SpecAmend {
        reason: String,
    },
    SpecReopen {
        key: String,
        #[serde(default)]
        reason: Option<String>,
    },
    SpecDecision {
        content: String,
    },
    SpecHandoff {
        key: String,
        target: String,
        #[serde(default)]
        note: Option<String>,
    },
    SpecCheckList,
    SpecCheckAdd {
        name: String,
        #[serde(default)]
        kind: String,
        #[serde(default)]
        repo: Option<String>,
        #[serde(default)]
        command: String,
    },
    SpecCheckPass {
        id: String,
        passed: bool,
        #[serde(default)]
        output: Option<String>,
    },
    SpecValidate,
    SpecSyncDesign,
    SpecConsolidate {
        #[serde(default)]
        include_proposal: bool,
        #[serde(default)]
        target_agent: Option<String>,
    },
    /// 方案挑刺结论上报：`verdict` 为 `pass` 或 `block`
    SpecCritic {
        verdict: String,
        #[serde(default)]
        summary: String,
        #[serde(default)]
        expected_change_key: Option<String>,
        #[serde(default)]
        expected_proposal_version: Option<u32>,
        #[serde(default)]
        expected_design_revision: Option<u32>,
        #[serde(default)]
        dispatch_id: Option<u64>,
    },
    SpecBugAdd {
        title: String,
        #[serde(default)]
        severity: Option<String>,
        #[serde(default)]
        related_task: Option<String>,
        #[serde(default)]
        body: Option<String>,
        #[serde(default)]
        attachments: Vec<String>,
    },
    /// 归因建议（`confirmed=false`），可选严重级别建议（旧 IPC 缺省 `None`）
    SpecBugTriage {
        id: u32,
        kind: String,
        reason: String,
        #[serde(default)]
        severity: Option<crate::flow::BugSeverity>,
    },
    /// 手动调整缺陷严重级别（先同步 `bugs/BUG-N.md` 头部与历史，已关闭拒绝）
    SpecBugSeverity {
        id: u32,
        severity: crate::flow::BugSeverity,
    },
    /// 确认关闭为非缺陷（`kind=invalid, confirmed=true`）
    SpecBugClose {
        id: u32,
        #[serde(default)]
        reason: Option<String>,
    },
    SpecBugEscalate {
        id: u32,
        reason: String,
    },
    SpecBugList,
    SpecBugLinkProposal {
        id: u32,
        #[serde(default)]
        external_note: Option<String>,
        #[serde(default)]
        sync: bool,
        #[serde(default)]
        absorbed_reason: Option<String>,
    },
    DiscoverySync {
        #[serde(default)]
        discovery_id: Option<String>,
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        final_title: Option<String>,
        #[serde(default)]
        final_summary: Option<String>,
        #[serde(default)]
        suggested_slug: Option<String>,
        #[serde(default)]
        result_file: Option<String>,
        #[serde(default)]
        promoted_change: Option<String>,
    },
    SpecPromote {
        slug: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        summary: Option<String>,
        #[serde(default)]
        discovery_id: Option<String>,
        #[serde(default)]
        result_file: Option<String>,
        #[serde(default)]
        quick: bool,
    },
}

/// IPC 鉴权令牌无效错误码
pub const IPC_ERR_AUTH_INVALID: &str = "auth_invalid";
/// IPC 客户端与服务端应用风味不一致错误码
pub const IPC_ERR_FLAVOR_MISMATCH: &str = "flavor_mismatch";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcResponse {
    pub ok: bool,
    pub message: String,
    #[serde(default)]
    pub data: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

impl IpcResponse {
    pub fn ok_msg(msg: impl Into<String>) -> Self {
        Self {
            ok: true,
            message: msg.into(),
            data: None,
            error_code: None,
        }
    }

    pub fn ok_data(msg: impl Into<String>, data: serde_json::Value) -> Self {
        Self {
            ok: true,
            message: msg.into(),
            data: Some(data),
            error_code: None,
        }
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: msg.into(),
            data: None,
            error_code: None,
        }
    }

    pub fn err_code(code: impl Into<String>, msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: msg.into(),
            data: None,
            error_code: Some(code.into()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineEvent {
    pub timestamp: i64,
    pub workspace_id: Uuid,
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub from_label: Option<String>,
    #[serde(default)]
    pub to_label: Option<String>,
    pub kind: String,
    pub summary: String,
    /// 本次派发唯一标识（仅规划派发消息写入，用于精确关联出队/投递事件）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_uid: Option<Uuid>,
    /// 实际承接投递的终端实例 ID（用于校验消息确实投递到派发时绑定的终端）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_instance_id: Option<Uuid>,
}
