//! Arbiter 原生 PTY 终端池、本地 IPC 与跨终端唤醒编排

pub mod flow;
pub mod hub;
pub mod ipc_server;
pub mod protocol;
pub mod terminal;

pub use flow::{
    AdvanceMode, BugEvent, BugKind, BugRecord, BugReqChangeSource, BugReqChangeStatus, BugSeverity,
    BugTriage, CriticOutcome, CriticVerdict, DecisionEntry, DeliveryRecord, FlowCheckItem,
    FlowCheckKind, FlowCheckStatus, FlowMode, FlowRuntimeOverlay, FlowTask, FlowTaskEvent,
    MergeTasksOutcome, ProposalBaseline, RepoScopeSuggestion, RepoScopeSuggestionKind,
    RepoScopeSuggestionStatus,
    ReviewFinding, ReviewDeliveryOutcome, RoleBindings, SpecAmendment, StageAgentRoutes, StageFlowEvent, StageFlowKind,
    StageRouteSlot, StageSessionPolicy, StageSlot, TeamPreset, ValidateSnapshot,
    WorkspaceFlowConfig, CODE_REVIEW_PHASE_PREFIX, bug_stage, code_review_phase_tag, critic_version,
    has_stale_or_drifted_state, is_code_review_phase_tag, is_human_actor,
    is_manual_acceptance_task, is_proposal_design_drifted, is_task_blocked,
    load_global_stage_agent_routes,
    merge_openspec_tasks, merge_openspec_tasks_with_revision, merge_openspec_tasks_with_revision_ex,
    overlay_storage_key,
    resolve_effective_role_agent, save_global_stage_agent_routes, stage_agent_routes_path,
    unblocked_next_todo,
};
pub use hub::{
    BusyTerminalSummary, PendingCodeReviewRequest, PendingMessage, PersistedWorkspaceInbox,
    RepoTopologyEvent, ReviewCommitOutcome, SavedTerminalEntry, SwarmHub, WorkspaceAggregatedState,
    WorkspaceSessionRecord,
};
pub use ipc_server::{
    ActiveIpcRecord, IPC_ACTIVE_VERSION, IpcServer, send_ipc_request,
    send_ipc_request_with_discovery,
};
pub use protocol::{
    AgentRole, AgentState, IPC_ERR_AUTH_INVALID, IpcRequest, IpcRequestEnvelope, IpcResponse,
    PeerInfo, SwarmTask, SwarmTaskStatus, TimelineEvent, WorkspaceBoard,
};
pub use terminal::{
    DEFAULT_SCROLLBACK_LINES, ManagedTerminal, TerminalCursorShape, TerminalRow,
    TerminalSearchMatch, TerminalSearchOptions, TerminalSnapshot, TerminalSpan,
    TerminalSpawnConfig,
};
