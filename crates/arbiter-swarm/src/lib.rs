//! Arbiter 原生 PTY 终端池、本地 IPC 与跨终端唤醒编排

pub mod flow;
pub mod hub;
pub mod ipc_server;
pub mod protocol;
pub mod terminal;

pub use flow::{
    AdvanceMode, BugEvent, BugKind, BugRecord, BugReqChangeSource, BugReqChangeStatus, BugSeverity,
    BugTriage, CriticDispatchState, CriticOutcome, CriticVerdict, DecisionEntry, DeliveryRecord,
    FlowCheckItem, FlowCheckKind, FlowCheckStatus, FlowMode, FlowRuntimeOverlay, FlowTask,
    FlowTaskEvent, GlobalFlowDefaults, MergeTasksOutcome, PersistedCriticDispatch,
    ProposalBaseline, RepoScopeSuggestion, RepoScopeSuggestionKind, RepoScopeSuggestionStatus,
    ReviewDeliveryOutcome, ReviewFinding, RoleBindings, SpecAmendment, StageAgentRoutes,
    StageFlowEvent, StageFlowKind, StageRouteSlot, StageSessionPolicy, StageSlot, TeamPreset,
    ValidateSnapshot, WorkspaceFlowConfig, CODE_REVIEW_PHASE_PREFIX,
    DEFAULT_AUTO_CRITIC_REPLAN_MAX_ROUNDS, REQUIREMENT_PHASE_TAG, bug_stage,
    clamp_auto_critic_replan_max_rounds, code_review_phase_tag, critic_version,
    effective_auto_critic_replan_max_rounds, global_auto_critic_replan_max_rounds,
    has_stale_or_drifted_state, is_code_review_phase_tag, is_human_actor,
    is_manual_acceptance_task, is_proposal_design_drifted, is_requirement_phase_tag,
    is_task_blocked, is_terminal_compatible_with_target_phase, load_global_flow_defaults,
    load_global_stage_agent_routes, merge_openspec_tasks, merge_openspec_tasks_with_revision,
    merge_openspec_tasks_with_revision_ex, normalize_legacy_phase_tag, overlay_storage_key,
    phase_tag_display_label, resolve_effective_role_agent, save_global_auto_critic_replan_max_rounds,
    save_global_flow_defaults, save_global_stage_agent_routes, stage_agent_routes_path,
    unblocked_next_todo,
};
pub use hub::{
    ActiveCriticDispatch, BusyTerminalSummary, CodeReviewDeliveryIdentity, DeliveryDisposition,
    MAX_AUTO_HOPS, MAX_SAME_TASK_REJECT_HOPS, PendingCodeReviewDecision,
    PendingCodeReviewRequest, PendingDeliveryMeta, PendingMessage, PersistedWorkspaceInbox,
    RepoTopologyEvent, SavedTerminalEntry, SwarmHub, WorkspaceAggregatedState,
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
    DEFAULT_SCROLLBACK_LINES, ManagedTerminal, PasteCommitToken, PasteInjectError,
    TerminalCursorShape, TerminalRow, TerminalSearchMatch, TerminalSearchOptions,
    TerminalSnapshot, TerminalSpan, TerminalSpawnConfig, is_explicit_cancel_input,
};
