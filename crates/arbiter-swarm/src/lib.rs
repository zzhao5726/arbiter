//! Arbiter 原生 PTY 终端池、本地 IPC 与跨终端唤醒编排

pub mod flow;
pub mod hub;
pub mod ipc_server;
pub mod protocol;
pub mod terminal;

pub use flow::{
    AdvanceMode, BugEvent, BugKind, BugRecord, BugSeverity, BugTriage, CriticOutcome,
    CriticVerdict, ValidateSnapshot, bug_stage, DecisionEntry, FlowCheckItem, FlowCheckKind, FlowCheckStatus, FlowMode,
    FlowRuntimeOverlay, FlowTask, FlowTaskEvent, ProposalBaseline, RepoScopeSuggestion,
    RepoScopeSuggestionKind, RepoScopeSuggestionStatus, ReviewFinding, RoleBindings, SpecAmendment,
    StageAgentRoutes, StageFlowEvent, StageFlowKind, StageRouteSlot, StageSessionPolicy,
    StageSlot, TeamPreset, WorkspaceFlowConfig, has_stale_or_drifted_state, critic_version,
    is_proposal_design_drifted, is_task_blocked, load_global_stage_agent_routes,
    merge_openspec_tasks, merge_openspec_tasks_with_revision, overlay_storage_key,
    resolve_effective_role_agent, save_global_stage_agent_routes, stage_agent_routes_path,
    unblocked_next_todo,
};
pub use hub::{
    BusyTerminalSummary, PendingMessage, PersistedWorkspaceInbox, RepoTopologyEvent,
    SavedTerminalEntry, SwarmHub, WorkspaceAggregatedState, WorkspaceSessionRecord,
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
