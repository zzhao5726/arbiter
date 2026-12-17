//! Arbiter 原生 PTY 终端池、本地 IPC 与跨终端唤醒编排

pub mod flow;
pub mod hub;
pub mod ipc_server;
pub mod protocol;
pub mod terminal;

pub use flow::{
    BugEvent, BugKind, BugRecord, BugReqChangeSource, BugReqChangeStatus, BugSeverity,
    BugTriage, ClearedExternalAmendExplore, CriticDispatchState, CriticOutcome, CriticVerdict,
    DecisionEntry, DeliveryRecord,
    FlowCheckItem, FlowCheckKind, FlowCheckStatus, FlowMode, FlowRuntimeOverlay, FlowTask,
    FlowTaskEvent, GlobalFlowDefaults, MergeTasksOutcome, ParallelApplySession,
    ParallelWaveContinueMeta, PendingReworkDispatch, PendingReviewBatchSummary,
    PendingWaveDispatchRecord, PersistedCriticDispatch, ProposalBaseline, RepoScopeSuggestion,
    RepoScopeSuggestionKind, RepoScopeSuggestionStatus, ReviewDeliveryOutcome,
    ReviewDispatchState, ReviewFinding, SpecAmendment, StageAgentRoutes, StageFlowEvent,
    StageFlowKind, StageRouteSlot, StageSessionPolicy, StageSlot, ValidateSnapshot,
    WorkspaceFlowConfig,
    CODE_REVIEW_PHASE_PREFIX, DEFAULT_AUTO_CRITIC_REPLAN_MAX_ROUNDS, MERGE_PHASE_PREFIX,
    REQUIREMENT_PHASE_TAG, WaveDispatchDeliveryState, bug_stage,
    clamp_auto_critic_replan_max_rounds, code_review_phase_tag,
    compute_effective_design_docs_sha256,
    compute_effective_design_docs_sha256_with_primary,
    compute_matching_legacy_effective_design_docs_sha256,
    compute_matching_legacy_effective_design_docs_sha256_with_primary,
    critic_version,
    effective_auto_critic_replan_max_rounds, effective_max_auto_review_rounds,
    effective_max_rework_rounds,
    filter_effective_business_repos,
    filter_effective_repo_pairs, format_amend_explore_source_label,
    format_unfinished_dependencies,
    global_auto_critic_replan_max_rounds, global_max_auto_review_rounds,
    global_max_rework_rounds,
    has_stale_or_drifted_state, is_code_review_phase_tag,
    is_human_actor, is_manual_acceptance_task, is_merge_phase_tag,
    is_proposal_design_drifted,
    is_requirement_phase_tag, is_task_blocked, is_terminal_compatible_with_target_phase,
    load_global_flow_defaults, load_global_stage_agent_routes, merge_openspec_tasks,
    merge_openspec_tasks_with_revision, merge_openspec_tasks_with_revision_ex,
    merge_phase_tag, migrate_legacy_max_auto_review_rounds, normalize_legacy_phase_tag,
    now_unix_ms, overlay_storage_key, phase_tag_display_label,
    redundant_repo_names, resolve_effective_primary_repo_name,
    same_amend_explore_context,
    save_global_auto_critic_replan_max_rounds, save_global_flow_defaults,
    save_global_max_auto_review_rounds,
    save_global_stage_agent_routes, stage_agent_routes_path, newly_unblocked_parallel_wave_todos,
    unblocked_next_todo, unfinished_task_dependencies,
};
pub use hub::{
    ActiveCriticDispatch, ActiveEditBatch, BatchReviewDeliverOutcome, BatchReviewVerdictOutcome,
    BusyTerminalSummary, ConsolidateDispatchResult, DesignRevisionBumpOutcome,
    ForceDeliverAllReport, ForceDeliverSkippedTerminal,
    MAX_AUTO_HOPS, PendingBatchDeliver,
    PendingCodeReviewDecision, PendingCodeReviewRequest, PendingDeliveryMeta, PendingMessage,
    PendingReviewBatch, PendingReviewBatchFlushReason, PendingReviewBatchSnapshot,
    PersistedWorkspaceInbox, REVIEW_BATCH_IDLE_FLUSH_SECS, REVIEW_BATCH_MAX_WAIT_SECS,
    RepoTopologyEvent, ReviewBatchSource, ReviewBatchTaskSnapshot, ReviewCommitOutcome,
    SavedTerminalEntry, SwarmHub,
    WorkspaceAggregatedState, WorkspaceSessionRecord,
};
pub use ipc_server::{
    ActiveIpcRecord, IPC_ACTIVE_VERSION, IpcServer, send_ipc_request,
    send_ipc_request_with_discovery,
};
pub use protocol::{
    AgentRole, AgentState, IPC_ERR_AUTH_INVALID, IpcRequest, IpcRequestEnvelope, IpcResponse,
    PeerInfo, SpecReviewBatchRejectItem, SwarmTask, SwarmTaskStatus, TimelineEvent,
};
pub use terminal::{
    DEFAULT_SCROLLBACK_LINES, ManagedTerminal, PasteInjectError,
    TerminalCursorShape, TerminalRow, TerminalSearchMatch, TerminalSearchOptions,
    TerminalSnapshot, TerminalSpan, TerminalSpawnConfig, is_explicit_cancel_input,
};
