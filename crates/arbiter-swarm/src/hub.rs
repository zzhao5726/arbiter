use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use arbiter_pty_host::{HostTerminalInfo, PtyHostClient};
use arbiter_plugin::{
    CODE_REVIEW_SCOPE_GUARD, CliProvider, OPENSPEC_DESIGN_CRITIC_SCOPE_GUARD, OpenSpecTaskItem,
    RepoValidateTarget, WorkspacePromptContext, append_openspec_task, build_collab_prompt,
    build_launch_command_with_model_and_effort, compute_change_dir_fingerprint_multi,
    compute_design_docs_sha256, compute_matching_legacy_design_docs_sha256, compute_sha256_hex,
    compute_validate_docs_sha256, create_openspec_change_ex, delete_openspec_task_by_key,
    detect_live_process_session, detect_native_default_model,
    find_subrepo_change_dir, is_legacy_design_docs_fingerprint, native_session_exists,
    parse_proposal_version_header, parse_tasks_markdown, prepare_openspec_task_dispatch,
    provider_has_stop_hook, query_session_title, render_workspace_custom_prompt,
    resolve_subrepo_change_dir, set_openspec_task_done_by_key, sync_proposal_to_target_repos,
    validate_openspec_workspace_ex,
};
use arbiter_workspace::{
    ProjectStore, RemoveSubRepoOptions, WorkspaceKind, add_sub_repos,
    remove_sub_repo_with_options,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use crate::flow::{
    RepoScopeSuggestion, RepoScopeSuggestionKind, RepoScopeSuggestionStatus,
};
use crate::flow::{
    AdvanceMode, BugEvent, BugKind, BugReqChangeSource, BugReqChangeStatus, BugRecord,
    BugSeverity, BugTriage, CriticDispatchState, CriticOutcome, CriticVerdict, DecisionEntry,
    DeliveryRecord, FlowCheckItem, FlowCheckKind, FlowCheckStatus, FlowMode, FlowRuntimeOverlay,
    FlowTask, FlowTaskEvent, MergeTasksOutcome, PersistedCriticDispatch, ProposalBaseline,
    ReviewDeliveryOutcome, ReviewDispatchState, ReviewFinding, SpecAmendment, StageAgentRoutes,
    StageFlowEvent, StageFlowKind, StageSlot, ValidateSnapshot, WorkspaceFlowConfig, bug_stage,
    check_claim_conflict, clamp_auto_critic_replan_max_rounds, effective_auto_critic_replan_max_rounds,
    global_auto_critic_replan_max_rounds, has_stale_or_drifted_state, is_code_review_phase_tag,
    is_human_actor, is_manual_acceptance_task, is_proposal_design_drifted, is_task_blocked,
    load_global_stage_agent_routes, merge_openspec_tasks_with_review_reservation, now_unix_ts,
    overlay_storage_key, save_global_auto_critic_replan_max_rounds, save_global_stage_agent_routes,
    unblocked_next_todo,
};
use crate::protocol::{
    AgentRole, AgentState, IpcRequest, IpcRequestEnvelope, IpcResponse, PeerInfo, SwarmTask,
    SwarmTaskStatus, TimelineEvent, WorkspaceBoard,
};
use crate::terminal::{
    BACKGROUND_SCROLLBACK_LINES, BACKGROUND_TRIM_GRACE_SECS, DEFAULT_SCROLLBACK_LINES,
    HostedAttachConfig, InboxWriteStatus, ManagedTerminal, TerminalPalette, TerminalSpawnConfig,
    TerminalTriggerRule, collect_descendant_pids, empty_process_tree, refresh_process_tree,
};

pub const MAX_AUTO_HOPS: u32 = 6;
pub const MAX_SAME_TASK_REJECT_HOPS: u32 = 4;
const COLD_START_TIMEOUT_SECS: u64 = 25;

/// 内存态方案挑刺在途投递身份令牌
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveCriticDispatch {
    pub workspace_id: Uuid,
    pub dispatch_id: u64,
    pub change_key: String,
    pub proposal_version: u32,
    pub design_revision: u32,
    pub bind_gen: u64,
    pub agent_name: String,
}

/// 收件箱消息绑定的可核验、可取消投递元数据
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PendingDeliveryMeta {
    // 旧预览版的审查包仅在恢复时识别并撤销，保留同队列中的普通消息。
    CodeReview {},
    DesignCritic(ActiveCriticDispatch),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingMessage {
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub from_header: String,
    #[serde(default)]
    pub from_label: Option<String>,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub is_auto_hop: bool,
    #[serde(default)]
    pub delivery_kind: String,
    #[serde(default)]
    pub submission_uncertain: bool,
    /// 审查包所属派发 ID（同 ID 仅留 1 份）
    #[serde(default)]
    pub review_dispatch_id: Option<String>,
    /// overlay 尚未确认落盘 `Delivered` 时为 true，出队与清理都必须跳过
    #[serde(default)]
    pub pending_overlay_commit: bool,
    /// 挑刺派发等可核验投递元数据（领取前复核，确认提交后回写已提交态）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_meta: Option<PendingDeliveryMeta>,
    /// 领取时复用空闲终端前按该阶段槽位触发预紧缩
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_compact_slot: Option<StageSlot>,
}

struct InFlightMessage {
    terminal_id: Uuid,
    message: PendingMessage,
    count_auto_hop: bool,
}
/// `<arbiter_home>/run/terminal-caller-tokens.json` 条目：仅存单向哈希，绝不含明文
#[derive(Debug, Clone, Serialize, Deserialize)]
struct TerminalCallerTokenEntry {
    workspace_id: Uuid,
    agent_name: String,
    caller_token_hash: String,
    created_at_unix: i64,
}

/// 审批调用方身份：桌面人类（看板按钮，不经 IPC）或携带令牌的 IPC 终端
enum ApprovalCaller<'a> {
    #[allow(dead_code)] // 看板路径直接调用 flow_approve_task，不经 IPC 校验
    DesktopHuman,
    IpcTerminal { agent_name: &'a str, caller_token: &'a str },
}

/// 审查包三阶段提交结果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewCommitOutcome {
    Skipped,
    Delivered,
    /// 已入队但 overlay 未确认落盘，等待后台对账
    DeferredCommitRetry,
}

/// 待后台静默拉起变更专属代码审查会话（`code_review:<change_key>`）的投递请求
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingCodeReviewRequest {
    pub workspace_id: Uuid,
    pub change_key: String,
    pub task_key: String,
    pub actor: String,
    pub review_msg: String,
    pub review_dispatch_id: String,
    pub expected_revision: u32,
    pub expected_review_rounds: u32,
    pub is_auto: bool,
}

/// 第一层待拉起代码审查请求前置复核结论
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingCodeReviewDecision {
    Ready,
    Drop,
    MarkUndelivered { reason: String },
}

#[derive(Debug, Clone)]
enum CancelScope {
    ExternalCodeReviewDisabled,
    ChangeSwitched { new_change_key: String },
    ColdStartTimedOut { agent_name: String },
    TerminalClosed { agent_name: String },
    TaskInvalidated { change_key: String, task_key: String },
    CircuitBroken,
}

/// 持久化在 ~/.arbiter/workspaces/<id>/inboxes.json 的待投递队列快照
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PersistedWorkspaceInbox {
    #[serde(default)]
    pub inboxes: HashMap<String, VecDeque<PendingMessage>>,
    #[serde(default)]
    pub auto_hop_count: u32,
    #[serde(default)]
    pub circuit_broken: bool,
    #[serde(default)]
    pub updated_at_unix: u64,
}

/// 持久化在 ~/.arbiter/workspaces/<id>/terminals.json 的终端会话记录
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedTerminalEntry {
    pub agent_name: String,
    pub provider_id: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub phase_tag: Option<String>,
    #[serde(default)]
    pub phase_tag_migrated: bool,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub session_title: Option<String>,
    #[serde(default)]
    pub custom_title: Option<String>,
    #[serde(default)]
    pub auto_titled: bool,
    #[serde(default)]
    pub is_active: bool,
    /// 会话首次创建时间（秒），`0` 表示未知（存量记录）
    #[serde(default)]
    pub created_at_unix: u64,
    /// 关联的 `arbiter-pty-host` 托管终端 UUID（存量记录缺省为 `None`）
    #[serde(default)]
    pub host_terminal_id: Option<Uuid>,
}

/// 持久化在 ~/.arbiter/workspaces/<id>/sessions.json 的工作空间级会话归属记录
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceSessionRecord {
    pub provider_id: String,
    pub session_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub custom_title: Option<String>,
    #[serde(default)]
    pub auto_titled: bool,
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    #[serde(default)]
    pub updated_at: u64,
}

#[derive(Default)]
struct WorkspaceSwarmState {
    terminals: Vec<Arc<ManagedTerminal>>,
    inboxes: HashMap<String, VecDeque<PendingMessage>>,
    in_flight: HashMap<String, InFlightMessage>,
    forced_deliveries: HashMap<String, usize>,
    auto_hop_count: u32,
    same_task_auto_hops: HashMap<(String, String), u32>,
    circuit_broken: bool,
    timeline: Vec<TimelineEvent>,
    board: Option<WorkspaceBoard>,
    flow_config: Option<WorkspaceFlowConfig>,
    flow_overlays: HashMap<String, FlowRuntimeOverlay>,
    last_spec_fingerprint: u64,
    spec_seq: u64,
    flow_bind_gen: u64,
    saved_terminals: Option<Vec<SavedTerminalEntry>>,
    session_records: Option<Vec<WorkspaceSessionRecord>>,
    /// 审查包落盘对账中：下一次后台循环需幂等收尾
    needs_review_commit_reconcile: bool,
    review_commit_reconcile_failed_at: Option<Instant>,
    backgrounded_at: Option<Instant>,
    #[cfg(test)]
    fail_next_delivery: bool,
}

/// 工作区级聚合状态快照（供左侧栏聚合状态灯使用）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceAggregatedState {
    None,
    Idle,
    Busy,
    WaitingApproval,
}

/// 工作区仓库拓扑变更事件（供 UI 消费清理 Tab / LSP 会话等）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepoTopologyEvent {
    Mounted {
        workspace_id: Uuid,
        added_repos: Vec<String>,
    },
    Removed {
        workspace_id: Uuid,
        repo_name: String,
        worktree_path: PathBuf,
    },
}

/// 运行中或待审批终端摘要（供退出确认弹窗展示跨工作区活跃任务）
#[derive(Debug, Clone)]
pub struct BusyTerminalSummary {
    pub workspace_id: Uuid,
    pub workspace_name: String,
    pub agent_name: String,
    pub display_title: String,
    pub state: AgentState,
}

/// 全局多 Agent 协同编排中心
pub struct SwarmHub {
    arbiter_home: PathBuf,
    ctl_bin_dir: PathBuf,
    ipc_endpoint: RwLock<String>,
    ipc_token: String,
    store: Mutex<Option<Arc<Mutex<ProjectStore>>>>,
    workspaces: Mutex<HashMap<Uuid, WorkspaceSwarmState>>,
    active_workspace_id: Mutex<Option<Uuid>>,
    running: Arc<AtomicBool>,
    scheduler_active: AtomicBool,
    detached_on_shutdown: AtomicBool,
    pty_host: Mutex<Option<Arc<PtyHostClient>>>,
    pty_host_bin: RwLock<Option<PathBuf>>,
    pty_host_degraded: AtomicBool,
    provider_approval_patterns: RwLock<HashMap<String, Vec<String>>>,
    provider_ready_patterns: RwLock<HashMap<String, Vec<String>>>,
    shell_integration: AtomicBool,
    terminal_trigger_rules: RwLock<Vec<TerminalTriggerRule>>,
    terminal_palette: RwLock<Option<TerminalPalette>>,
    compact_cmds_by_provider: RwLock<HashMap<String, String>>,
    restored_workspaces: Mutex<HashSet<Uuid>>,
    self_weak: OnceLock<Weak<Self>>,
    ui_wakeup: Arc<RwLock<Option<Arc<dyn Fn() + Send + Sync>>>>,
    pty_activity_seq: Arc<AtomicU64>,
    spec_change_seq: Arc<AtomicU64>,
    dirty_spec_workspaces: Mutex<HashSet<Uuid>>,
    pending_replan_backoff_clears: Mutex<HashSet<Uuid>>,
    repo_op_locks: Mutex<HashMap<Uuid, Arc<Mutex<()>>>>,
    before_repo_remove: Mutex<Option<Arc<dyn Fn(&Path) + Send + Sync>>>,
    repo_change_seq: AtomicU64,
    repo_topology_events: Mutex<Vec<RepoTopologyEvent>>,
    pending_code_reviews: Mutex<Vec<PendingCodeReviewRequest>>,
    any_review_commit_reconcile_pending: AtomicBool,
}

/// 按被关闭终端聚合任务释放说明（同终端多任务合并为一条时间线）
fn released_note(released: &mut Vec<(String, Vec<String>)>, owner: &str, note: String) {
    if let Some(entry) = released.iter_mut().find(|(a, _)| a == owner) {
        entry.1.push(note);
    } else {
        released.push((owner.to_string(), vec![note]));
    }
}

impl SwarmHub {
    pub fn new(arbiter_home: PathBuf, ctl_bin_dir: PathBuf) -> Arc<Self> {
        let token = Uuid::new_v4().to_string();
        let hub = Arc::new(Self {
            arbiter_home,
            ctl_bin_dir,
            ipc_endpoint: RwLock::new(String::new()),
            ipc_token: token,
            store: Mutex::new(None),
            workspaces: Mutex::new(HashMap::new()),
            active_workspace_id: Mutex::new(None),
            running: Arc::new(AtomicBool::new(true)),
            scheduler_active: AtomicBool::new(false),
            detached_on_shutdown: AtomicBool::new(false),
            pty_host: Mutex::new(None),
            pty_host_bin: RwLock::new(None),
            pty_host_degraded: AtomicBool::new(false),
            provider_approval_patterns: RwLock::new(HashMap::new()),
            provider_ready_patterns: RwLock::new(HashMap::new()),
            shell_integration: AtomicBool::new(true),
            terminal_trigger_rules: RwLock::new(Vec::new()),
            terminal_palette: RwLock::new(None),
            compact_cmds_by_provider: RwLock::new(HashMap::new()),
            restored_workspaces: Mutex::new(HashSet::new()),
            self_weak: OnceLock::new(),
            ui_wakeup: Arc::new(RwLock::new(None)),
            pty_activity_seq: Arc::new(AtomicU64::new(1)),
            spec_change_seq: Arc::new(AtomicU64::new(1)),
            dirty_spec_workspaces: Mutex::new(HashSet::new()),
            pending_replan_backoff_clears: Mutex::new(HashSet::new()),
            repo_op_locks: Mutex::new(HashMap::new()),
            before_repo_remove: Mutex::new(None),
            repo_change_seq: AtomicU64::new(1),
            repo_topology_events: Mutex::new(Vec::new()),
            pending_code_reviews: Mutex::new(Vec::new()),
            any_review_commit_reconcile_pending: AtomicBool::new(false),
        });
        let _ = hub.self_weak.set(Arc::downgrade(&hub));

        Self::start_scheduler_loop(hub.clone());
        hub
    }

    pub fn set_pty_host_binary(&self, path: PathBuf) {
        if let Ok(mut g) = self.pty_host_bin.write() {
            *g = Some(path);
        }
        self.pty_host_degraded.store(false, Ordering::Release);
    }

    pub fn set_provider_approval_patterns(&self, patterns: HashMap<String, Vec<String>>) {
        if let Ok(mut g) = self.provider_approval_patterns.write() {
            *g = patterns;
        }
    }

    pub fn set_provider_ready_patterns(&self, patterns: HashMap<String, Vec<String>>) {
        if let Ok(mut g) = self.provider_ready_patterns.write() {
            *g = patterns;
        }
    }

    pub fn set_terminal_shell_integration(&self, enabled: bool) {
        self.shell_integration.store(enabled, Ordering::Relaxed);
    }

    pub fn set_terminal_palette(&self, palette: TerminalPalette) {
        if let Ok(workspaces) = self.workspaces.lock()
            && let Ok(mut stored) = self.terminal_palette.write()
            && *stored != Some(palette)
        {
            *stored = Some(palette);
            for term in workspaces.values().flat_map(|ws| &ws.terminals) {
                term.set_palette(palette);
            }
        }
    }

    pub fn set_terminal_trigger_rules(&self, rules: &[TerminalTriggerRule]) {
        if let Ok(workspaces) = self.workspaces.lock()
            && let Ok(mut stored) = self.terminal_trigger_rules.write()
            && stored.as_slice() != rules
        {
            *stored = rules.to_vec();
            for term in workspaces.values().flat_map(|ws| &ws.terminals) {
                term.set_trigger_rules(rules);
            }
        }
    }

    pub fn set_provider_compact_cmds(&self, cmds: HashMap<String, String>) {
        let filtered: HashMap<String, String> = cmds
            .into_iter()
            .filter_map(|(k, v)| {
                let trimmed = v.trim();
                if trimmed.is_empty() || trimmed.contains('\r') || trimmed.contains('\n') {
                    None
                } else {
                    Some((k, trimmed.to_string()))
                }
            })
            .collect();
        if let Ok(mut g) = self.compact_cmds_by_provider.write() {
            *g = filtered;
        }
    }

    pub fn is_workspace_restored(&self, ws_id: Uuid) -> bool {
        self.restored_workspaces
            .lock()
            .map(|g| g.contains(&ws_id))
            .unwrap_or(false)
    }

    pub fn mark_workspace_restored(&self, ws_id: Uuid) {
        if let Ok(mut g) = self.restored_workspaces.lock() {
            g.insert(ws_id);
        }
    }

    /// 查询当前前台活跃工作区 ID（短锁即放，禁止与 `workspaces` 嵌套持锁）
    pub fn active_workspace_id(&self) -> Option<Uuid> {
        self.active_workspace_id
            .lock()
            .ok()
            .and_then(|g| *g)
    }

    /// 同步当前前台活跃工作区：切离工作区记录后台计时并清空快照，切入工作区即时恢复 5,000 行回滚上限
    pub fn set_active_workspace(&self, active_ws_id: Option<Uuid>) {
        if let Ok(mut guard) = self.active_workspace_id.lock() {
            *guard = active_ws_id;
        }
        let mut restore_terms: Vec<Arc<ManagedTerminal>> = Vec::new();
        let mut bg_terms: Vec<Arc<ManagedTerminal>> = Vec::new();
        if let Ok(mut map) = self.workspaces.lock() {
            let now = Instant::now();
            for (&ws_id, ws_state) in map.iter_mut() {
                if Some(ws_id) == active_ws_id {
                    ws_state.backgrounded_at = None;
                    for term in &ws_state.terminals {
                        if term.max_scrollback() < DEFAULT_SCROLLBACK_LINES {
                            restore_terms.push(term.clone());
                        }
                    }
                } else if !ws_state.terminals.is_empty() {
                    if ws_state.backgrounded_at.is_none() {
                        ws_state.backgrounded_at = Some(now);
                    }
                    bg_terms.extend(ws_state.terminals.iter().cloned());
                }
            }
        }
        for term in bg_terms {
            term.clear_cached_snapshot();
        }
        for term in restore_terms {
            term.set_scrollback_limit(DEFAULT_SCROLLBACK_LINES);
        }
    }

    pub fn is_pty_host_active(&self) -> bool {
        let client_connected = self
            .pty_host
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|c| c.is_connected()))
            .unwrap_or(false);
        if !client_connected {
            if self.pty_host_degraded.load(Ordering::Acquire) {
                return false;
            }
            let has_any_terminal = self
                .workspaces
                .lock()
                .ok()
                .is_some_and(|m| m.values().any(|ws| !ws.terminals.is_empty()));
            if has_any_terminal {
                return false;
            }
            return self
                .pty_host_bin
                .read()
                .ok()
                .and_then(|g| {
                    g.as_ref()
                        .map(|p| !p.as_os_str().is_empty() && p.is_file())
                })
                .unwrap_or(false);
        }
        if let Ok(map) = self.workspaces.lock() {
            let mut has_any = false;
            let mut has_hosted = false;
            for ws in map.values() {
                for t in &ws.terminals {
                    has_any = true;
                    if t.is_hosted() {
                        has_hosted = true;
                    }
                }
            }
            if has_any && !has_hosted {
                return false;
            }
        }
        true
    }

    pub fn connect_or_start_pty_host(&self) -> Option<Arc<PtyHostClient>> {
        let mut guard = self.pty_host.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(client) = guard.as_ref()
            && client.is_connected()
        {
            self.pty_host_degraded.store(false, Ordering::Release);
            return Some(client.clone());
        }

        match PtyHostClient::connect_existing(&self.arbiter_home) {
            Ok(Some(client)) => {
                self.pty_host_degraded.store(false, Ordering::Release);
                *guard = Some(client.clone());
                return Some(client);
            }
            Ok(None) => {}
            Err(err) => {
                eprintln!("[arbiter-swarm] 探测已有 PTY Host 失败: {err:#}");
            }
        }

        let bin_opt = self.pty_host_bin.read().ok().and_then(|g| g.clone());
        let Some(bin) = bin_opt.filter(|p| !p.as_os_str().is_empty() && p.is_file()) else {
            self.pty_host_degraded.store(true, Ordering::Release);
            *guard = None;
            return None;
        };

        match PtyHostClient::connect_or_start(&self.arbiter_home, &bin) {
            Ok(client) => {
                self.pty_host_degraded.store(false, Ordering::Release);
                *guard = Some(client.clone());
                Some(client)
            }
            Err(err) => {
                eprintln!(
                    "[arbiter-swarm] 启动并连接 PTY Host ({}) 失败，将平滑降级本地直连 PTY: {err:#}",
                    bin.display()
                );
                self.pty_host_degraded.store(true, Ordering::Release);
                *guard = None;
                None
            }
        }
    }

    pub fn busy_terminals_summary(&self) -> Vec<BusyTerminalSummary> {
        let collected: Vec<(Uuid, String, String, AgentState)> = {
            let Ok(map) = self.workspaces.lock() else {
                return Vec::new();
            };
            let mut items = Vec::new();
            for (&ws_id, ws_state) in map.iter() {
                for t in &ws_state.terminals {
                    let st = t.agent_state();
                    if matches!(st, AgentState::Busy | AgentState::WaitingApproval) {
                        items.push((ws_id, t.agent_name.clone(), t.display_title(), st));
                    }
                }
            }
            items
        };
        if collected.is_empty() {
            return Vec::new();
        }
        let ws_names: HashMap<Uuid, String> = {
            let mut names = HashMap::new();
            if let Ok(store_guard) = self.store.lock()
                && let Some(store_arc) = store_guard.as_ref()
                && let Ok(store) = store_arc.lock()
            {
                for (ws_id, _, _, _) in &collected {
                    names.entry(*ws_id).or_insert_with(|| {
                        store
                            .get_workspace(*ws_id)
                            .map(|w| w.name.clone())
                            .unwrap_or_else(|| ws_id.to_string())
                    });
                }
            }
            names
        };
        collected
            .into_iter()
            .map(
                |(workspace_id, agent_name, display_title, state)| BusyTerminalSummary {
                    workspace_name: ws_names
                        .get(&workspace_id)
                        .cloned()
                        .unwrap_or_else(|| workspace_id.to_string()),
                    workspace_id,
                    agent_name,
                    display_title,
                    state,
                },
            )
            .collect()
    }

    pub fn pty_activity_seq(&self) -> u64 {
        self.pty_activity_seq.load(Ordering::Relaxed)
    }

    pub fn spec_change_seq(&self) -> u64 {
        self.spec_change_seq.load(Ordering::Acquire)
    }

    pub fn workspace_spec_seq(&self, workspace_id: Uuid) -> u64 {
        self.workspaces
            .lock()
            .ok()
            .and_then(|m| m.get(&workspace_id).map(|w| w.spec_seq))
            .unwrap_or(0)
    }

    pub fn workspace_flow_bind_gen(&self, workspace_id: Uuid) -> u64 {
        let Ok(mut map) = self.workspaces.lock() else {
            return 0;
        };
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        ws.flow_bind_gen = ws.flow_bind_gen.max(cfg.flow_bind_gen);
        ws.flow_bind_gen
    }

    /// 取出当前待对账/后台自动推进的脏工作区列表
    pub fn take_dirty_spec_workspaces(&self) -> Vec<Uuid> {
        let Ok(mut g) = self.dirty_spec_workspaces.lock() else {
            return Vec::new();
        };
        g.drain().collect()
    }

    /// 取出因调高回流上限而需要清除 `AutoChainKind::Replan` 退避计数的工作区列表
    pub fn take_replan_backoff_clear_workspaces(&self) -> Vec<Uuid> {
        let Ok(mut g) = self.pending_replan_backoff_clears.lock() else {
            return Vec::new();
        };
        g.drain().collect()
    }

    fn mark_workspace_spec_dirty_locked(&self, workspace_id: Uuid, ws: &mut WorkspaceSwarmState) {
        ws.spec_seq = ws.spec_seq.wrapping_add(1);
        self.spec_change_seq.fetch_add(1, Ordering::Release);
        if let Ok(mut g) = self.dirty_spec_workspaces.lock() {
            g.insert(workspace_id);
        }
    }

    pub fn mark_workspace_spec_dirty(&self, workspace_id: Uuid) {
        if let Ok(mut map) = self.workspaces.lock() {
            let ws = map.entry(workspace_id).or_default();
            self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        } else {
            self.spec_change_seq.fetch_add(1, Ordering::Release);
            if let Ok(mut g) = self.dirty_spec_workspaces.lock() {
                g.insert(workspace_id);
            }
        }
        self.notify_ui();
    }

    pub fn repo_change_seq(&self) -> u64 {
        self.repo_change_seq.load(Ordering::Relaxed)
    }

    pub fn repo_op_lock(&self, workspace_id: Uuid) -> Arc<Mutex<()>> {
        let mut guard = self
            .repo_op_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard
            .entry(workspace_id)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn set_before_repo_remove_hook(&self, hook: Arc<dyn Fn(&Path) + Send + Sync>) {
        if let Ok(mut g) = self.before_repo_remove.lock() {
            *g = Some(hook);
        }
    }

    pub fn take_repo_topology_events(&self) -> Vec<RepoTopologyEvent> {
        let Ok(mut g) = self.repo_topology_events.lock() else {
            return Vec::new();
        };
        std::mem::take(&mut *g)
    }

    /// 取出待后台静默拉起专属代码审查会话的投递请求队列
    /// 原子 `Queued -> InFlight`：落盘成功才交给调用方，失败留队重试，派发 ID 已过期的请求直接丢弃
    pub fn take_pending_code_reviews(&self) -> Vec<PendingCodeReviewRequest> {
        let reqs = {
            let Ok(mut g) = self.pending_code_reviews.lock() else {
                return Vec::new();
            };
            std::mem::take(&mut *g)
        };
        if reqs.is_empty() {
            return reqs;
        }
        let mut out = Vec::new();
        let mut retry = Vec::new();
        {
            let Ok(mut map) = self.workspaces.lock() else {
                if let Ok(mut g) = self.pending_code_reviews.lock() {
                    g.extend(reqs);
                }
                return Vec::new();
            };
            for req in reqs {
                let Some(ws) = map.get_mut(&req.workspace_id) else {
                    continue;
                };
                let overlay = Self::ensure_overlay_locked(
                    &self.arbiter_home,
                    req.workspace_id,
                    ws,
                    &req.change_key,
                );
                let Some(task) = overlay.tasks.iter_mut().find(|t| t.key == req.task_key) else {
                    continue;
                };
                if task.status != SwarmTaskStatus::Review
                    || task.review_dispatch_state != ReviewDispatchState::Queued
                    || task.active_review_dispatch_id.as_deref()
                        != Some(req.review_dispatch_id.as_str())
                {
                    continue;
                }
                task.review_dispatch_state = ReviewDispatchState::InFlight;
                let snap = overlay.clone();
                match Self::write_overlay_disk(
                    &self.arbiter_home,
                    req.workspace_id,
                    &req.change_key,
                    &snap,
                ) {
                    Ok(()) => out.push(req),
                    Err(e) => {
                        eprintln!("[arbiter-swarm] 审查派发 Queued->InFlight 落盘失败，保留重试: {e:#}");
                        if let Some(t) = overlay.tasks.iter_mut().find(|t| t.key == req.task_key) {
                            t.review_dispatch_state = ReviewDispatchState::Queued;
                        }
                        retry.push(req);
                    }
                }
            }
        }
        if !retry.is_empty()
            && let Ok(mut g) = self.pending_code_reviews.lock()
        {
            g.extend(retry);
        }
        out
    }

    fn push_pending_code_review(&self, req: PendingCodeReviewRequest) {
        if let Ok(mut g) = self.pending_code_reviews.lock() {
            if let Some(existing) = g.iter_mut().find(|r| {
                r.workspace_id == req.workspace_id
                    && r.change_key == req.change_key
                    && r.task_key == req.task_key
            }) {
                *existing = req;
            } else {
                g.push(req);
            }
        }
    }

    fn record_repo_topology_event(&self, event: RepoTopologyEvent) {
        if let Ok(mut g) = self.repo_topology_events.lock() {
            g.push(event);
        }
        self.repo_change_seq.fetch_add(1, Ordering::Relaxed);
    }

    pub fn set_ipc_info(&self, endpoint: String) {
        if let Ok(mut g) = self.ipc_endpoint.write() {
            *g = endpoint;
        }
    }

    pub fn ipc_token(&self) -> &str {
        &self.ipc_token
    }

    pub fn attach_project_store(&self, store: Arc<Mutex<ProjectStore>>) {
        if let Ok(mut g) = self.store.lock() {
            *g = Some(store);
        }
    }

    pub fn set_ui_wakeup(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut g) = self.ui_wakeup.write() {
            *g = Some(cb);
        }
    }

    fn notify_ui(&self) {
        self.pty_activity_seq.fetch_add(1, Ordering::Relaxed);
        if let Ok(g) = self.ui_wakeup.read()
            && let Some(cb) = g.as_ref()
        {
            cb();
        }
    }

    /// 后台巡检线程：300ms 检查 PTY 静默转 Idle（进程树遍历按需 1500ms 节流），自动出队唤醒并同步真实会话 ID/标题
    fn start_scheduler_loop(hub: Arc<Self>) {
        if hub
            .scheduler_active
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        thread::spawn(move || {
            let mut sys = empty_process_tree();
            let mut last_proc_refresh: Option<Instant> = None;
            let mut ticks: u64 = 0;
            loop {
                while hub.running.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(300));
                ticks = ticks.wrapping_add(1);
                let periodic_probe = ticks % 15 == 0;
                let check_spec_fp = ticks % 5 == 0;
                let need_proc_scan = hub.workspaces.lock().ok().is_some_and(|map| {
                    map.values().any(|ws_state| {
                        ws_state.terminals.iter().any(|t| {
                            t.is_alive()
                                && (matches!(
                                    t.agent_state(),
                                    AgentState::Busy | AgentState::Starting
                                ) || (periodic_probe && t.provider_id != "shell"))
                        })
                    })
                });
                if need_proc_scan
                    && last_proc_refresh
                        .is_none_or(|ts| ts.elapsed() >= Duration::from_millis(1500))
                {
                    refresh_process_tree(&mut sys);
                    last_proc_refresh = Some(Instant::now());
                }
                let mut changed = false;

                struct SessionProbeTask {
                    ws_id: Uuid,
                    agent_name: String,
                    provider_id: String,
                    pids: Vec<u32>,
                    cwd: PathBuf,
                    spawned_unix: u64,
                    cur_sid: Option<String>,
                    has_custom: bool,
                    has_auto_title: bool,
                }
                let mut probe_tasks: Vec<SessionProbeTask> = Vec::new();
                let mut sync_candidates: Vec<(Uuid, String, String)> = Vec::new();
                let mut global_claimed_sids: HashSet<String> = HashSet::new();
                let mut fp_targets: Vec<(Uuid, PathBuf, String, WorkspaceFlowConfig, u64)> =
                    Vec::new();

                let mut pending_deliveries = Vec::new();
                if let Ok(mut map) = hub.workspaces.lock() {
                    let now_secs = now_unix().max(0) as u64;

                    for (&ws_id, ws_state) in map.iter_mut() {
                        for t in &ws_state.terminals {
                            if let Some(sid) = t.session_id() {
                                global_claimed_sids.insert(sid);
                            }
                        }
                        for rec in hub.ensure_session_records_loaded(ws_id, ws_state).iter() {
                            global_claimed_sids.insert(rec.session_id.clone());
                        }
                    }

                    for (ws_id, ws_state) in map.iter_mut() {
                        let mut idle_agents: Vec<String> = Vec::new();
                        let mut busy_agents: Vec<String> = Vec::new();
                        for term in &ws_state.terminals {
                            let settled_idle = term.try_settle_idle(sys.as_ref(), 2000);
                            if settled_idle {
                                changed = true;
                                // ColdStartReady 静音：跳过完成提示，仅 TurnIdle 进入 idle_agents
                                if term.provider_id != "shell" && !term.is_last_idle_silent() {
                                    idle_agents.push(term.agent_name.clone());
                                }
                            }

                            if term.is_alive() && term.provider_id != "shell" {
                                if term.agent_state() == AgentState::Busy {
                                    busy_agents.push(term.agent_name.clone());
                                }
                                let cur_sid = term.session_id();
                                if let Some(ref existing_sid) = cur_sid
                                    && (settled_idle || periodic_probe)
                                {
                                    let records = ws_state.session_records.as_deref().unwrap_or(&[]);
                                    let matched_rec = records.iter().find(|r| {
                                        r.provider_id == term.provider_id
                                            && r.session_id == *existing_sid
                                    });
                                    let cur_title = term.session_title().unwrap_or_default();
                                    let needs_sync = match matched_rec {
                                        None => true,
                                        Some(rec) => {
                                            term.custom_title().is_none()
                                                && !cur_title.trim().is_empty()
                                                && cur_title.trim() != rec.title.trim()
                                        }
                                    };
                                    if needs_sync {
                                        sync_candidates.push((
                                            *ws_id,
                                            term.provider_id.clone(),
                                            existing_sid.clone(),
                                        ));
                                    }
                                }
                                let recently_started =
                                    now_secs.saturating_sub(term.spawned_unix) <= 30;
                                let need_probe = settled_idle
                                    || (periodic_probe && (cur_sid.is_none() || recently_started));
                                if need_probe
                                    && let Some(sys_ref) = sys.as_ref()
                                    && let Some(root_pid) = term.child_pid()
                                {
                                    let pids = collect_descendant_pids(root_pid, sys_ref);
                                    probe_tasks.push(SessionProbeTask {
                                        ws_id: *ws_id,
                                        agent_name: term.agent_name.clone(),
                                        provider_id: term.provider_id.clone(),
                                        pids,
                                        cwd: term.cwd.clone(),
                                        spawned_unix: term.spawned_unix,
                                        cur_sid,
                                        has_custom: term.custom_title().is_some(),
                                        has_auto_title: term.auto_titled(),
                                    });
                                }
                            }
                        }

                        for agent in idle_agents {
                            if Self::mark_stop_hook_hint_locked(
                                &hub.arbiter_home,
                                *ws_id,
                                ws_state,
                                &agent,
                            ) {
                                changed = true;
                            }
                        }

                        for agent in busy_agents {
                            if Self::clear_stop_hook_hint_for_agent_locked(
                                &hub.arbiter_home,
                                *ws_id,
                                ws_state,
                                &agent,
                            ) {
                                changed = true;
                            }
                        }

                        // 25s 冷启动超时分级清理：仅取消该终端自动审查包并条件回滚，普通派发队列保留待顶部一键发送
                        let mut timed_out_agents: Vec<String> = Vec::new();
                        for term in &ws_state.terminals {
                            if term.is_alive()
                                && term.provider_id != "shell"
                                && term.agent_state() == AgentState::Starting
                                && !term.is_cold_start_timed_out()
                                && term.spawned_at.elapsed()
                                    >= Duration::from_secs(COLD_START_TIMEOUT_SECS)
                            {
                                if term.set_cold_start_timed_out(true) {
                                    changed = true;
                                }
                                timed_out_agents.push(term.agent_name.clone());
                            }
                        }
                        for agent_name in timed_out_agents {
                            if Self::cancel_pending_code_reviews_locked(
                                &hub.arbiter_home,
                                &hub.pending_code_reviews,
                                *ws_id,
                                ws_state,
                                CancelScope::ColdStartTimedOut { agent_name },
                                "终端冷启动超过 25s 未就绪，已退出自动审查投递",
                            ) {
                                changed = true;
                                Self::save_inboxes_disk_locked(&hub.arbiter_home, *ws_id, ws_state);
                            }
                        }

                        // 熔断态兜底清扫残余在途自动审查包
                        if ws_state.circuit_broken
                            && Self::cancel_pending_code_reviews_locked(
                                &hub.arbiter_home,
                                &hub.pending_code_reviews,
                                *ws_id,
                                ws_state,
                                CancelScope::CircuitBroken,
                                "工作区处于熔断状态，清理在途自动审查包",
                            )
                        {
                            changed = true;
                            Self::save_inboxes_disk_locked(&hub.arbiter_home, *ws_id, ws_state);
                        }

                        // 领取时保留原消息，应用重启后由人核对未结束的投递。
                        let first_claim = pending_deliveries.len();
                        let terms_snapshot = ws_state.terminals.clone();
                        for term in &terms_snapshot {
                            let name = &term.agent_name;
                            let forced = ws_state.forced_deliveries.contains_key(name);
                            let state = term.agent_state();
                            if !term.is_alive()
                                || ws_state.in_flight.contains_key(name)
                                || (state != AgentState::Idle && !(forced && state == AgentState::Busy))
                                || term.is_in_stop_idle_grace()
                                || term.is_awaiting_initial_ready()
                                || term.is_paste_submitting()
                                || term.is_draft_dirty_needs_manual_check()
                                || (!forced && term.is_cold_start_timed_out())
                            {
                                continue;
                            }

                            let Some(queue) = ws_state.inboxes.get_mut(name) else {
                                continue;
                            };
                            if queue.front().is_some_and(|message| message.submission_uncertain) {
                                continue;
                            }
                            // 未确认 overlay 落盘的审查包禁止出队抢跑
                            let index = if forced || !ws_state.circuit_broken {
                                queue.iter().position(|message| !message.pending_overlay_commit)
                            } else {
                                queue.iter().position(|message| {
                                    !message.is_auto_hop && !message.pending_overlay_commit
                                })
                            };
                            let Some(index) = index else { continue };
                            let count_auto_hop = queue[index].is_auto_hop && !forced;
                            if count_auto_hop {
                                if ws_state.auto_hop_count >= MAX_AUTO_HOPS {
                                    ws_state.circuit_broken = true;
                                    Self::save_inboxes_disk_locked(&hub.arbiter_home, *ws_id, ws_state);
                                    changed = true;
                                    continue;
                                }
                                let reserved_hops = ws_state.in_flight.values()
                                    .filter(|pending| pending.count_auto_hop)
                                    .count() as u32;
                                if ws_state.auto_hop_count + reserved_hops >= MAX_AUTO_HOPS {
                                    continue;
                                }
                            }
                            if !forced && term.is_in_user_typing_cooldown() {
                                term.set_waiting_cooldown(true);
                                changed = true;
                                continue;
                            }
                            let (critic_meta, pre_compact_slot) =
                                (queue[index].delivery_meta.clone(), queue[index].pre_compact_slot);
                            // 重启后磁盘队列可能仍有已撤销的旧轮次，领取前按当前任务复核。
                            let valid = if let Some(did) = queue[index].review_dispatch_id.clone() {
                                let cfg = Self::ensure_flow_config_locked(&hub.arbiter_home, *ws_id, ws_state);
                                let key = active_overlay_key(&cfg);
                                let overlay = Self::ensure_overlay_locked(&hub.arbiter_home, *ws_id, ws_state, &key);
                                overlay.tasks.iter().any(|task| {
                                    task.status == SwarmTaskStatus::Review
                                        && task.review_dispatch_state == ReviewDispatchState::Delivered
                                        && task.active_review_dispatch_id.as_deref() == Some(did.as_str())
                                        && task.reviewer.as_deref() == Some(name.as_str())
                                })
                            } else if let Some(PendingDeliveryMeta::DesignCritic(disp)) = critic_meta {
                                disp.agent_name == *name
                                    && Self::validate_critic_dispatch_locked(
                                        &hub.arbiter_home, *ws_id, ws_state, &disp,
                                    )
                            } else {
                                true
                            };
                            if !valid {
                                if let Some(queue) = ws_state.inboxes.get_mut(name) {
                                    queue.remove(index);
                                }
                                if let Some(count) = ws_state.forced_deliveries.get_mut(name) {
                                    *count = count.saturating_sub(1);
                                    if *count == 0 {
                                        ws_state.forced_deliveries.remove(name);
                                    }
                                }
                                Self::save_inboxes_disk_locked(&hub.arbiter_home, *ws_id, ws_state);
                                hub.mark_workspace_spec_dirty_locked(*ws_id, ws_state);
                                changed = true;
                                continue;
                            }
                            let pre_compact_cmd = pre_compact_slot
                                .filter(|_| term.agent_state() == AgentState::Idle)
                                .and_then(|slot| {
                                    let routes = Self::ensure_flow_config_locked(
                                        &hub.arbiter_home,
                                        *ws_id,
                                        ws_state,
                                    )
                                    .stage_agent_routes
                                    .unwrap_or_else(|| {
                                        load_global_stage_agent_routes(&hub.arbiter_home)
                                    });
                                    if !routes.slot(slot).pre_compact_on_reuse {
                                        return None;
                                    }
                                    hub.compact_cmds_by_provider
                                        .read()
                                        .ok()
                                        .and_then(|cmds| cmds.get(&term.provider_id).cloned())
                                        .filter(|cmd| !cmd.trim().is_empty())
                                });
                            let Some(queue) = ws_state.inboxes.get_mut(name) else {
                                continue;
                            };
                            let Some(mut message) = queue.remove(index) else { continue };
                            // 领取时清掉预紧缩槽，失败重投不再重复压缩
                            if pre_compact_cmd.is_some() {
                                message.pre_compact_slot = None;
                            }
                            if let Some(count) = ws_state.forced_deliveries.get_mut(name) {
                                *count -= 1;
                                if *count == 0 {
                                    ws_state.forced_deliveries.remove(name);
                                }
                            }
                            let text = format_injected_message(
                                &message.from,
                                &message.from_header,
                                &message.content,
                            );
                            ws_state.in_flight.insert(name.clone(), InFlightMessage {
                                terminal_id: term.terminal_instance_id(),
                                message,
                                count_auto_hop,
                            });
                            pending_deliveries.push((term.clone(), text, forced, pre_compact_cmd));
                        }
                        if pending_deliveries.len() > first_claim
                            && !Self::save_inboxes_disk_locked(&hub.arbiter_home, *ws_id, ws_state)
                        {
                            for (term, _, _, _) in pending_deliveries.drain(first_claim..) {
                                if let Some(claim) = ws_state.in_flight.remove(&term.agent_name) {
                                    ws_state.inboxes.entry(term.agent_name.clone())
                                        .or_default().push_front(claim.message);
                                }
                            }
                        }
                    }
                }

                for (term, text, forced, pre_compact_cmd) in pending_deliveries {
                    let worker_hub = hub.clone();
                    let worker_term = term.clone();
                    if let Err(error) = thread::Builder::new()
                        .name("arbiter-inbox-delivery".into())
                        .spawn(move || {
                            let mut idle_only = !forced;
                            if let Some(cmd) = pre_compact_cmd
                                && worker_term.try_submit_pre_compact_if_idle(&cmd)
                            {
                                // 压缩已把终端置为 Busy，随后注入不能再要求 Idle
                                idle_only = false;
                            }
                            let outcome = worker_term.try_inject_bracketed_paste(text, idle_only);
                            worker_hub.finish_inbox_delivery(&worker_term, outcome);
                        })
                    {
                        hub.finish_inbox_delivery(&term, Err(error.into()));
                    }
                }

                // 每 15s 巡检后台非活跃工作区（独立于 sys_ref，覆盖全终端 Idle 或仅 shell 场景），宽限满 120s 后锁外 TOCTOU 双检裁剪至 500 行
                if ticks % 50 == 0 {
                    let cur_active = hub.active_workspace_id();
                    let mut trim_targets: Vec<(Uuid, Arc<ManagedTerminal>)> = Vec::new();
                    if let Ok(mut map) = hub.workspaces.lock() {
                        let now = Instant::now();
                        for (&ws_id, ws_state) in map.iter_mut() {
                            if Some(ws_id) != cur_active && !ws_state.terminals.is_empty() {
                                if ws_state.backgrounded_at.is_none() {
                                    ws_state.backgrounded_at = Some(now);
                                }
                                if ws_state.backgrounded_at.is_some_and(|bg_at| {
                                    now.saturating_duration_since(bg_at)
                                        >= Duration::from_secs(BACKGROUND_TRIM_GRACE_SECS)
                                }) {
                                    for term in &ws_state.terminals {
                                        if term.max_scrollback() > BACKGROUND_SCROLLBACK_LINES
                                            && !term.is_paste_submitting()
                                        {
                                            trim_targets.push((ws_id, term.clone()));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    for (ws_id, term) in trim_targets {
                        if hub.active_workspace_id() == Some(ws_id) || term.is_paste_submitting() {
                            continue;
                        }
                        term.set_scrollback_limit(BACKGROUND_SCROLLBACK_LINES);
                        if hub.active_workspace_id() == Some(ws_id) {
                            term.set_scrollback_limit(DEFAULT_SCROLLBACK_LINES);
                        }
                    }
                }

                // 锁外执行进程会话句柄探测、标题刷新及待落盘会话校验，避免持锁 I/O（已绑定 session_id 永不改绑）
                if !probe_tasks.is_empty() || !sync_candidates.is_empty() {
                    let mut updates: Vec<(Uuid, String, Option<String>, Option<String>)> =
                        Vec::new();
                    for task in probe_tasks {
                        if let Some(existing_sid) = &task.cur_sid {
                            if !task.has_custom
                                && !task.has_auto_title
                                && let Some(t) = query_session_title(
                                    &task.provider_id,
                                    existing_sid,
                                    Some(&task.cwd),
                                )
                            {
                                updates.push((task.ws_id, task.agent_name, None, Some(t)));
                            }
                        } else if let Some((sid, title_opt)) = detect_live_process_session(
                            &task.provider_id,
                            &task.pids,
                            &task.cwd,
                            task.spawned_unix,
                            &global_claimed_sids,
                        ) {
                            global_claimed_sids.insert(sid.clone());
                            updates.push((
                                task.ws_id,
                                task.agent_name,
                                Some(sid),
                                if task.has_custom || task.has_auto_title {
                                    None
                                } else {
                                    title_opt
                                },
                            ));
                        }
                    }

                    let confirmed_sync_ws: HashSet<Uuid> = sync_candidates
                        .into_iter()
                        .filter(|(_, pid, sid)| native_session_exists(pid, sid))
                        .map(|(ws_id, _, _)| ws_id)
                        .collect();

                    if (!updates.is_empty() || !confirmed_sync_ws.is_empty())
                        && let Ok(mut map) = hub.workspaces.lock()
                    {
                        let mut dirty_ws: HashSet<Uuid> = confirmed_sync_ws;
                        for (ws_id, agent_name, new_sid, new_title) in updates {
                            if let Some(ws_state) = map.get_mut(&ws_id)
                                && let Some(term) = ws_state
                                    .terminals
                                    .iter()
                                    .find(|t| t.agent_name == agent_name)
                            {
                                let mut term_dirty = false;
                                if let Some(sid) = new_sid
                                    && term.session_id().is_none()
                                    && term.set_session_id(Some(sid))
                                {
                                    term_dirty = true;
                                }
                                if let Some(title) = new_title
                                    && term.custom_title().is_none()
                                    && !term.auto_titled()
                                    && term.set_session_title(Some(title))
                                {
                                    term_dirty = true;
                                }
                                if term_dirty {
                                    dirty_ws.insert(ws_id);
                                    changed = true;
                                }
                            }
                        }
                        for ws_id in dirty_ws {
                            if let Some(ws_state) = map.get_mut(&ws_id) {
                                hub.save_terminals_disk(ws_id, ws_state);
                                let recs: Vec<WorkspaceSessionRecord> = ws_state
                                    .terminals
                                    .iter()
                                    .filter_map(|term| {
                                        if term.provider_id != "shell"
                                            && let Some(sid) = term.session_id()
                                            && native_session_exists(&term.provider_id, &sid)
                                        {
                                            Some(WorkspaceSessionRecord {
                                                provider_id: term.provider_id.clone(),
                                                session_id: sid,
                                                title: term.session_title().unwrap_or_default(),
                                                custom_title: term.custom_title(),
                                                auto_titled: term.auto_titled(),
                                                cwd: Some(term.cwd.clone()),
                                                updated_at: now_unix().max(0) as u64,
                                            })
                                        } else {
                                            None
                                        }
                                    })
                                    .collect();
                                for rec in recs {
                                    hub.upsert_session_record_in_state(ws_id, ws_state, rec);
                                }
                            }
                        }
                    }
                }

                if check_spec_fp
                    && let Ok(mut map) = hub.workspaces.lock()
                {
                    for (ws_id, ws_state) in map.iter_mut() {
                        let cfg =
                            Self::ensure_flow_config_locked(&hub.arbiter_home, *ws_id, ws_state);
                        if let (Some(root), Some(chg)) =
                            (cfg.spec_root.clone(), cfg.active_change.clone())
                        {
                            fp_targets.push((
                                *ws_id,
                                root,
                                chg,
                                cfg,
                                ws_state.last_spec_fingerprint,
                            ));
                        }
                    }
                }

                if !fp_targets.is_empty() {
                    let mut fp_updates: Vec<(Uuid, u64)> = Vec::new();
                    for (ws_id, root, chg, cfg, prev_fp) in fp_targets {
                        let (biz_repos, chg_id) = hub.workspace_business_repos(ws_id, &cfg);
                        let extra_dirs: Vec<PathBuf> = biz_repos
                            .iter()
                            .filter_map(|(_, rpath)| {
                                find_subrepo_change_dir(rpath, &chg, chg_id.as_deref())
                            })
                            .collect();
                        let next_fp =
                            compute_change_dir_fingerprint_multi(&root, &chg, &extra_dirs);
                        if next_fp != prev_fp {
                            fp_updates.push((ws_id, next_fp));
                        }
                    }
                    if !fp_updates.is_empty()
                        && let Ok(mut map) = hub.workspaces.lock()
                    {
                        for (ws_id, next_fp) in fp_updates {
                            if let Some(ws_state) = map.get_mut(&ws_id) {
                                ws_state.last_spec_fingerprint = next_fp;
                                hub.mark_workspace_spec_dirty_locked(ws_id, ws_state);
                            }
                        }
                        changed = true;
                    }
                }

                if changed {
                    hub.notify_ui();
                }
                }
                hub.scheduler_active.store(false, Ordering::SeqCst);
                if hub.running.load(Ordering::SeqCst)
                    && hub
                        .scheduler_active
                        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok()
                {
                    continue;
                }
                break;
            }
        });
    }

    /// 在指定工作区内启动一个原生 CLI 终端（默认编码角色，兼容既有调用）
    pub fn spawn_terminal(
        &self,
        workspace_id: Uuid,
        agent_name: String,
        provider: &CliProvider,
        resume_continue: bool,
        cols: u16,
        rows: u16,
    ) -> Result<Arc<ManagedTerminal>> {
        self.spawn_terminal_with_role(
            workspace_id,
            agent_name,
            AgentRole::Coder.as_str().to_string(),
            provider,
            resume_continue,
            cols,
            rows,
        )
    }

    /// 在指定工作区内启动带明确协同角色（lead / coder / reviewer / worker）的 CLI 终端
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_terminal_with_role(
        &self,
        workspace_id: Uuid,
        agent_name: String,
        role: String,
        provider: &CliProvider,
        resume_continue: bool,
        cols: u16,
        rows: u16,
    ) -> Result<Arc<ManagedTerminal>> {
        self.spawn_terminal_full(
            workspace_id,
            agent_name,
            role,
            provider,
            resume_continue,
            None,
            cols,
            rows,
        )
    }

    /// 完整终端启动入口：支持指定原生 session_id 恢复，以及工作区上下文与固定提示词注入
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_terminal_full(
        &self,
        workspace_id: Uuid,
        agent_name: String,
        role: String,
        provider: &CliProvider,
        resume_continue: bool,
        resume_session_id: Option<String>,
        cols: u16,
        rows: u16,
    ) -> Result<Arc<ManagedTerminal>> {
        self.spawn_terminal_with_stage(
            workspace_id,
            agent_name,
            role,
            provider,
            resume_continue,
            resume_session_id,
            cols,
            rows,
            None,
            None,
        )
    }

    /// 阶段路由终端启动入口：支持模型覆写（安全透传给支持的 CLI）与阶段标签标记
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_terminal_with_stage(
        &self,
        workspace_id: Uuid,
        agent_name: String,
        role: String,
        provider: &CliProvider,
        resume_continue: bool,
        resume_session_id: Option<String>,
        cols: u16,
        rows: u16,
        model_override: Option<String>,
        phase_tag: Option<String>,
    ) -> Result<Arc<ManagedTerminal>> {
        self.spawn_terminal_with_stage_and_effort(
            workspace_id,
            agent_name,
            role,
            provider,
            resume_continue,
            resume_session_id,
            cols,
            rows,
            model_override,
            None,
            phase_tag,
        )
    }

    /// 阶段路由终端启动入口（含推理强度 `effort` 覆写）
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_terminal_with_stage_and_effort(
        &self,
        workspace_id: Uuid,
        agent_name: String,
        role: String,
        provider: &CliProvider,
        resume_continue: bool,
        resume_session_id: Option<String>,
        cols: u16,
        rows: u16,
        model_override: Option<String>,
        effort_override: Option<String>,
        phase_tag: Option<String>,
    ) -> Result<Arc<ManagedTerminal>> {
        let migrated = phase_tag
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());
        self.spawn_terminal_inner(
            workspace_id,
            agent_name,
            role,
            provider,
            resume_continue,
            resume_session_id,
            cols,
            rows,
            model_override,
            None,
            effort_override,
            None,
            phase_tag,
            migrated,
            None,
            0,
            None,
        )
    }

    pub fn spawn_shell_with_cwd(
        &self,
        workspace_id: Uuid,
        agent_name: String,
        provider: &CliProvider,
        cwd: Option<PathBuf>,
        cols: u16,
        rows: u16,
    ) -> Result<Arc<ManagedTerminal>> {
        anyhow::ensure!(provider.id == "shell", "只有交互式 Shell 可以继承终端工作目录");
        self.spawn_terminal_inner(
            workspace_id, agent_name, AgentRole::Worker.as_str().to_string(), provider,
            false, None, cols, rows, None, None, None, None, None, false, None, 0,
            cwd.filter(|path| path.is_absolute() && path.is_dir()),
        )
    }

    /// 迁移存量旧 `"planning"` 会话阶段标签（严禁读取 `custom_title`，仅对 `auto_titled == true` 按受信任前缀判定）
    pub fn normalize_legacy_phase_tag(entry: &mut SavedTerminalEntry) -> bool {
        crate::flow::normalize_legacy_phase_tag(
            &mut entry.phase_tag,
            &mut entry.phase_tag_migrated,
            entry.auto_titled,
            entry.session_title.as_deref(),
        )
    }

    /// 重启恢复已保存的终端会话（不向 CLI 盲注 --model，完整保留 SavedTerminalEntry 的 model、effort、phase_tag 与恢复标题至 sessions.json/terminals.json）
    pub fn restore_saved_terminal(
        &self,
        workspace_id: Uuid,
        entry: &SavedTerminalEntry,
        provider: &CliProvider,
        cols: u16,
        rows: u16,
    ) -> Result<Arc<ManagedTerminal>> {
        let mut normalized = entry.clone();
        Self::normalize_legacy_phase_tag(&mut normalized);
        self.spawn_terminal_inner(
            workspace_id,
            normalized.agent_name,
            normalized.role,
            provider,
            false,
            normalized.session_id,
            cols,
            rows,
            None,
            normalized.model,
            None,
            normalized.effort,
            normalized.phase_tag,
            normalized.phase_tag_migrated,
            Some((
                normalized.session_title,
                normalized.custom_title,
                normalized.auto_titled,
            )),
            normalized.created_at_unix,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_terminal_inner(
        &self,
        workspace_id: Uuid,
        agent_name: String,
        role: String,
        provider: &CliProvider,
        resume_continue: bool,
        resume_session_id: Option<String>,
        cols: u16,
        rows: u16,
        cli_model_override: Option<String>,
        display_model_override: Option<String>,
        cli_effort_override: Option<String>,
        display_effort_override: Option<String>,
        phase_tag: Option<String>,
        phase_tag_migrated: bool,
        saved_title_meta: Option<(Option<String>, Option<String>, bool)>,
        created_at_unix: u64,
        cwd_override: Option<PathBuf>,
    ) -> Result<Arc<ManagedTerminal>> {
        let clean_name = agent_name.trim().trim_start_matches('@').to_string();
        if clean_name.is_empty() {
            bail!("终端角色名不能为空");
        }
        let parsed_role = AgentRole::from_str_lossy(&role);
        let role_str = parsed_role.as_str().to_string();
        let clean_session_id = resume_session_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let clean_cli_model = cli_model_override
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let clean_cli_effort = cli_effort_override
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let clean_phase_tag = phase_tag
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let effective_display_model = if provider.id == "shell" {
            None
        } else {
            clean_cli_model
                .clone()
                .or_else(|| {
                    display_model_override
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                })
                .or_else(|| detect_native_default_model(&provider.id))
        };
        let effective_display_effort = if provider.id == "shell" {
            None
        } else {
            clean_cli_effort.clone().or_else(|| {
                display_effort_override
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
        };
        let preassigned_sid = if !resume_continue
            && clean_session_id.is_none()
            && provider.id != "shell"
            && provider.has_new_session_id_args()
        {
            Some(Uuid::new_v4().to_string())
        } else {
            None
        };

        let (cwd, root_dir, mounted_paths, ws_ctx) = {
            let store_guard = self
                .store
                .lock()
                .map_err(|e| anyhow::anyhow!("Store 锁异常: {e}"))?;
            let store_arc = store_guard.as_ref().context("尚未挂载 ProjectStore")?;
            let store = store_arc
                .lock()
                .map_err(|e| anyhow::anyhow!("Store 锁异常: {e}"))?;
            let ws = store
                .get_workspace(workspace_id)
                .with_context(|| format!("未找到工作区: {workspace_id}"))?;
            let proj = store
                .get_project(ws.project_id)
                .with_context(|| format!("未找到所属根项目: {}", ws.project_id))?;
            let mounted: Vec<PathBuf> = ws
                .worktree_spec()
                .map(|s| {
                    s.mounted_repos
                        .iter()
                        .map(|r| r.worktree_path.clone())
                        .collect()
                })
                .unwrap_or_default();
            let cwd = arbiter_workspace::strip_windows_verbatim_prefix(cwd_override.unwrap_or_else(|| match mounted.as_slice() {
                [repo] => repo.clone(),
                _ => ws.effective_dir(proj).to_path_buf(),
            }));
            let flow_cfg = self.workspace_flow_config(workspace_id);
            let spec_role = describe_terminal_spec_role(
                clean_phase_tag.as_deref(),
                &flow_cfg.role_bindings,
                &clean_name,
            );
            let (change_id, spec_hub_path, primary_repo, mounted_repos_summary) =
                extract_ws_prompt_extras(ws, proj, &flow_cfg);
            let ctx = WorkspacePromptContext {
                workspace_id: Some(workspace_id.to_string()),
                project_name: proj.name.clone(),
                workspace_name: ws.name.clone(),
                is_virtual: matches!(ws.kind, WorkspaceKind::Virtual),
                cwd: cwd.display().to_string(),
                root_dir: proj.root_path.display().to_string(),
                role_label: parsed_role.label().to_string(),
                role_duty: parsed_role.duty_prompt().to_string(),
                custom_prompt: ws.system_prompt.clone(),
                spec_root: flow_cfg.spec_root.as_ref().map(|p| p.display().to_string()),
                spec_change: flow_cfg.active_change.clone(),
                spec_role,
                change_id,
                spec_hub_path,
                primary_repo,
                mounted_repos_summary,
                commit_template: proj.commit_template.clone(),
            };
            (cwd, proj.root_path.clone(), mounted, ctx)
        };

        let tmp_dir = self
            .arbiter_home
            .join("workspaces")
            .join(workspace_id.to_string())
            .join("session-configs");

        // 若是 Worktree，将 RootProject 作为额外只读参考目录透传给支持 --add-dir 的 Provider
        let mut extra_dirs = Vec::new();
        if cwd != root_dir {
            extra_dirs.push(root_dir.clone());
        }

        let mut launch = build_launch_command_with_model_and_effort(
            provider,
            &clean_name,
            &extra_dirs,
            &tmp_dir,
            resume_continue,
            clean_session_id.as_deref(),
            preassigned_sid.as_deref(),
            &ws_ctx,
            clean_cli_model.as_deref(),
            clean_cli_effort.as_deref(),
        )?;

        // 先注入用户交互式/login shell 的基础环境变量（不覆盖 provider.env、PATH 与 ARBITER_*）
        for (k, v) in arbiter_plugin::collect_shell_env() {
            if matches!(
                k.as_str(),
                "PATH"
                    | "PWD"
                    | "OLDPWD"
                    | "SHLVL"
                    | "_"
                    | "TERM"
                    | "COLORTERM"
                    | "TERM_PROGRAM"
                    | "TERM_PROGRAM_VERSION"
                    | "TERM_SESSION_ID"
            ) || k.starts_with("ARBITER_")
            {
                continue;
            }
            launch.env.entry(k).or_insert(v);
        }

        // 构造注入环境变量与前置 $PATH（兼容桌面双击启动时精简的系统 PATH）
        let existing_path = std::env::var_os("PATH").unwrap_or_default();
        let mut path_entries = Vec::new();
        let mut seen = HashSet::new();
        let mut push_path = |p: PathBuf| {
            if !p.as_os_str().is_empty() && seen.insert(p.clone()) {
                path_entries.push(p);
            }
        };
        push_path(self.ctl_bin_dir.clone());
        for p in std::env::split_paths(&existing_path) {
            push_path(p);
        }
        for p in arbiter_plugin::collect_search_paths() {
            push_path(p);
        }
        if let Ok(joined) = std::env::join_paths(path_entries) {
            launch
                .env
                .insert("PATH".to_string(), joined.to_string_lossy().to_string());
        }

        let version_probe = if provider.side_chat_submit_mode
            == arbiter_plugin::provider::SideChatSubmitMode::SingleFrameBracketedCr
            && let Some(bin) = arbiter_plugin::provider::resolve_executable_in_env(&launch.bin)
            && let Ok(metadata) = fs::metadata(&bin)
        {
            // 启动与版本探测使用同一可执行路径。历史会话不得拿升级后的版本解锁。
            launch.bin = bin.to_string_lossy().into_owned();
            let mut probe = provider.clone();
            probe.bin.clone_from(&launch.bin);
            Some((probe, metadata))
        } else {
            None
        };

        let endpoint = self
            .ipc_endpoint
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        launch
            .env
            .insert("ARBITER_IPC_ENDPOINT".to_string(), endpoint);
        launch
            .env
            .insert("ARBITER_IPC_TOKEN".to_string(), self.ipc_token.clone());
        // 每终端私密令牌：子进程 env 传明文，这里只留哈希
        let caller_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        launch
            .env
            .insert("ARBITER_TERMINAL_TOKEN".to_string(), caller_token.clone());
        launch
            .env
            .insert("ARBITER_WORKSPACE_ID".to_string(), workspace_id.to_string());
        launch
            .env
            .insert("ARBITER_AGENT_NAME".to_string(), clean_name.clone());
        launch
            .env
            .insert("ARBITER_AGENT_ROLE".to_string(), role_str.clone());
        launch.env.insert(
            "ARBITER_ROOT_PROJECT_DIR".to_string(),
            root_dir.to_string_lossy().to_string(),
        );
        launch.env.insert(
            "ARBITER_HOME".to_string(),
            self.arbiter_home.to_string_lossy().to_string(),
        );
        let ctl_name = format!("arbiter-ctl{}", std::env::consts::EXE_SUFFIX);
        let ctl_path = if self.ctl_bin_dir.as_os_str().is_empty() {
            self.arbiter_home.join("bin").join(ctl_name)
        } else {
            self.ctl_bin_dir.join(ctl_name)
        };
        launch.env.insert(
            "ARBITER_CTL".to_string(),
            ctl_path.to_string_lossy().to_string(),
        );
        if let Some(sr) = &ws_ctx.spec_root {
            launch
                .env
                .insert("ARBITER_SPEC_ROOT".to_string(), sr.clone());
        }
        if let Some(sc) = &ws_ctx.spec_change {
            launch
                .env
                .insert("ARBITER_SPEC_CHANGE".to_string(), sc.clone());
        }
        if let Some(srole) = &ws_ctx.spec_role {
            launch
                .env
                .insert("ARBITER_SPEC_ROLE".to_string(), srole.clone());
        }
        if !mounted_paths.is_empty() {
            let joined_repos = mounted_paths
                .iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect::<Vec<_>>()
                .join(",");
            launch
                .env
                .insert("ARBITER_WORKTREE_REPOS".to_string(), joined_repos);
        }

        let mut first_hint = build_first_message_hint(&clean_name, parsed_role, &ws_ctx);
        if launch.use_first_message_hint && !launch.library_session_context.is_empty() {
            first_hint.push_str("\n\n");
            first_hint.push_str(&launch.library_session_context);
        }
        let is_resuming = resume_continue || clean_session_id.is_some();

        let seq_ref = self.pty_activity_seq.clone();
        let ui_wakeup_ref = self.ui_wakeup.clone();
        let wakeup_cb: Option<Arc<dyn Fn() + Send + Sync>> = Some(Arc::new(move || {
            seq_ref.fetch_add(1, Ordering::Relaxed);
            if let Ok(g) = ui_wakeup_ref.read()
                && let Some(cb) = g.as_ref()
            {
                cb();
            }
        }));
        let (restored_session_title, restored_custom_title, restored_auto_titled) =
            saved_title_meta.unwrap_or((None, None, false));
        let clean_restored_st = restored_session_title
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let clean_restored_ct = restored_custom_title
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let initial_session_title = clean_restored_st.or_else(|| {
            clean_session_id
                .as_deref()
                .and_then(|sid| query_session_title(&provider.id, sid, Some(&cwd)))
        });
        let effective_session_id = clean_session_id.clone().or(preassigned_sid);
        let pre_existing_old: Vec<Arc<ManagedTerminal>> = {
            let map = self
                .workspaces
                .lock()
                .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
            if let Some(ws_state) = map.get(&workspace_id) {
                if ws_state
                    .terminals
                    .iter()
                    .any(|t| t.agent_name == clean_name && t.is_alive())
                {
                    bail!("工作区内已存在活跃终端 @{clean_name}");
                }
                ws_state
                    .terminals
                    .iter()
                    .filter(|t| t.agent_name == clean_name)
                    .cloned()
                    .collect()
            } else {
                Vec::new()
            }
        };
        let mut killed_ptrs: Vec<*const ManagedTerminal> = Vec::with_capacity(pre_existing_old.len());
        for old in &pre_existing_old {
            old.kill();
            killed_ptrs.push(Arc::as_ptr(old));
        }

        let has_stop_hook = provider_has_stop_hook(&provider.id);
        let shell_integration = self.shell_integration.load(Ordering::Relaxed);
        let palette = self.terminal_palette.read().ok().and_then(|palette| *palette);
        let term = if let Some(client) = self.connect_or_start_pty_host() {
            let hosted_cfg = TerminalSpawnConfig {
                workspace_id,
                terminal_instance_id: launch.terminal_instance_id,
                agent_name: clean_name.clone(),
                role: role_str.clone(),
                provider_id: provider.id.clone(),
                provider_name: provider.name.clone(),
                model: effective_display_model.clone(),
                effort: effective_display_effort.clone(),
                phase_tag: clean_phase_tag.clone(),
                phase_tag_migrated,
                session_id: effective_session_id.clone(),
                session_title: initial_session_title.clone(),
                custom_title: clean_restored_ct.clone(),
                auto_titled: restored_auto_titled,
                bin: launch.bin.clone(),
                args: launch.args.clone(),
                cwd: cwd.clone(),
                env: launch.env.clone(),
                approval_patterns: launch.approval_patterns.clone(),
                ready_patterns: launch.ready_patterns.clone(),
                shell_integration,
                palette,
                use_first_message_hint: launch.use_first_message_hint,
                first_message_hint: first_hint.clone(),
                initial_first_message_sent: is_resuming,
                has_stop_hook,
                cols,
                rows,
                created_at_unix,
            };
            match ManagedTerminal::spawn_hosted(hosted_cfg, client, wakeup_cb.clone()) {
                Ok(t) => t,
                Err(err) => {
                    eprintln!(
                        "[arbiter-swarm] 通过 PTY Host 启动终端 @{clean_name} 失败，将降级本地直连 PTY: {err:#}"
                    );
                    self.pty_host_degraded.store(true, Ordering::Release);
                    ManagedTerminal::spawn(
                        TerminalSpawnConfig {
                            workspace_id,
                            terminal_instance_id: launch.terminal_instance_id,
                            agent_name: clean_name.clone(),
                            role: role_str,
                            provider_id: provider.id.clone(),
                            provider_name: provider.name.clone(),
                            model: effective_display_model,
                            effort: effective_display_effort,
                            phase_tag: clean_phase_tag,
                            phase_tag_migrated,
                            session_id: effective_session_id,
                            session_title: initial_session_title,
                            custom_title: clean_restored_ct,
                            auto_titled: restored_auto_titled,
                            bin: launch.bin,
                            args: launch.args,
                            cwd,
                            env: launch.env,
                            approval_patterns: launch.approval_patterns,
                            ready_patterns: launch.ready_patterns,
                            shell_integration,
                            palette,
                            use_first_message_hint: launch.use_first_message_hint,
                            first_message_hint: first_hint,
                            initial_first_message_sent: is_resuming,
                            has_stop_hook,
                            cols,
                            rows,
                            created_at_unix,
                        },
                        wakeup_cb,
                    )?
                }
            }
        } else {
            ManagedTerminal::spawn(
                TerminalSpawnConfig {
                    workspace_id,
                    terminal_instance_id: launch.terminal_instance_id,
                    agent_name: clean_name.clone(),
                    role: role_str,
                    provider_id: provider.id.clone(),
                    provider_name: provider.name.clone(),
                    model: effective_display_model,
                    effort: effective_display_effort,
                    phase_tag: clean_phase_tag,
                    phase_tag_migrated,
                    session_id: effective_session_id,
                    session_title: initial_session_title,
                    custom_title: clean_restored_ct,
                    auto_titled: restored_auto_titled,
                    bin: launch.bin,
                    args: launch.args,
                    cwd,
                    env: launch.env,
                    approval_patterns: launch.approval_patterns,
                    ready_patterns: launch.ready_patterns,
                    shell_integration,
                    palette,
                    use_first_message_hint: launch.use_first_message_hint,
                    first_message_hint: first_hint,
                    initial_first_message_sent: is_resuming,
                    has_stop_hook,
                    cols,
                    rows,
                    created_at_unix,
                },
                wakeup_cb,
            )?
        };

        let caller_token_hash = compute_sha256_hex(&caller_token);
        term.set_caller_token_hash(Some(caller_token_hash.clone()));
        if let Some(host_id) = term.host_terminal_id() {
            // 落盘失败即退化为无令牌，重连后审批 Fail-Closed，不阻断拉起
            if let Err(e) = self.upsert_terminal_caller_token(
                host_id,
                workspace_id,
                &clean_name,
                &caller_token_hash,
            ) {
                eprintln!("[arbiter-swarm] 写入终端令牌哈希失败: {e:#}");
            }
        }

        let is_active_ws = self.active_workspace_id() == Some(workspace_id);
        let mut conflict = false;
        let mut extra_old: Vec<Arc<ManagedTerminal>> = Vec::new();
        {
            let mut map = self
                .workspaces
                .lock()
                .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
            let ws_state = map.entry(workspace_id).or_default();
            if ws_state
                .terminals
                .iter()
                .any(|t| t.agent_name == clean_name && t.is_alive())
            {
                conflict = true;
            } else {
                ws_state.terminals.retain(|t| {
                    if t.agent_name == clean_name {
                        extra_old.push(t.clone());
                        false
                    } else {
                        true
                    }
                });
                if let Ok(rules) = self.terminal_trigger_rules.read() && !rules.is_empty() {
                    term.set_trigger_rules(&rules);
                }
                if let Some(palette) = self.terminal_palette.read().ok().and_then(|palette| *palette) {
                    term.set_palette(palette);
                }
                ws_state.terminals.push(term.clone());
                if !is_active_ws && ws_state.backgrounded_at.is_none() {
                    ws_state.backgrounded_at = Some(Instant::now());
                }
                self.save_terminals_disk(workspace_id, ws_state);
                if provider.id != "shell"
                    && let Some(sid) = term.session_id()
                    && (clean_session_id.is_some()
                        || native_session_exists(&term.provider_id, &sid))
                {
                    let rec = WorkspaceSessionRecord {
                        provider_id: term.provider_id.clone(),
                        session_id: sid,
                        title: term.session_title().unwrap_or_default(),
                        custom_title: term.custom_title(),
                        auto_titled: term.auto_titled(),
                        cwd: Some(term.cwd.clone()),
                        updated_at: now_unix().max(0) as u64,
                    };
                    self.upsert_session_record_in_state(workspace_id, ws_state, rec);
                }
            }
        }
        if conflict {
            term.kill();
            bail!("工作区内已存在活跃终端 @{clean_name}");
        }
        for old in extra_old {
            let ptr = Arc::as_ptr(&old);
            if !killed_ptrs.contains(&ptr) {
                old.kill();
            }
        }

        if let Some((provider, before)) = version_probe {
            let term = Arc::downgrade(&term);
            std::thread::spawn(move || {
                if let Some(version) = arbiter_plugin::probe_provider_version(&provider)
                    && let Ok(after) = fs::metadata(&provider.bin)
                    && before.len() == after.len()
                    && before.modified().ok() == after.modified().ok()
                    && let Some(term) = term.upgrade()
                {
                    term.record_cli_version_at_spawn(version);
                }
            });
        }

        self.notify_ui();
        Ok(term)
    }

    /// 关闭会话后释放归属任务：`Doing`/`Review` 统一释放回 `Todo`、`Todo` 清理指派；
    /// 返回各终端的释放说明及 overlay 是否需要保存。
    fn release_tasks_for_closed_agents_locked(
        &self,
        workspace_id: Uuid,
        ws: &mut WorkspaceSwarmState,
        change_key: &str,
        closed_agents: &HashSet<String>,
    ) -> (Vec<(String, Vec<String>)>, bool) {
        let now = now_unix_ts();
        let mut released: Vec<(String, Vec<String>)> = Vec::new();
        let mut overlay_dirty = false;
        let mut returned_to_todo = Vec::new();
        {
            let overlay = ws
                .flow_overlays
                .entry(change_key.to_string())
                .or_insert_with(|| Self::load_overlay_disk(&self.arbiter_home, workspace_id, change_key));
            for t in &mut overlay.tasks {
                let clean = |v: Option<&str>| {
                    v.map(|s| s.trim().trim_start_matches('@'))
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                };
                let assignee_clean = clean(t.assignee.as_deref());
                let reviewer_clean = clean(t.reviewer.as_deref());
                let closing_flight_reviewer = if reviewer_clean.is_none()
                    && matches!(
                        t.review_dispatch_state,
                        ReviewDispatchState::Queued | ReviewDispatchState::InFlight
                    )
                {
                    t.active_review_dispatch_id.as_ref().and_then(|did| {
                        closed_agents
                            .iter()
                            .find(|agent| {
                                let has_did =
                                    |m: &PendingMessage| m.review_dispatch_id.as_ref() == Some(did);
                                ws.inboxes.get(*agent).is_some_and(|q| q.iter().any(has_did))
                                    || ws.in_flight.get(*agent).is_some_and(|f| has_did(&f.message))
                            })
                            .cloned()
                    })
                } else {
                    None
                };
                let assignee_closed = assignee_clean
                    .as_deref()
                    .is_some_and(|a| closed_agents.contains(a));
                let reviewer_closed = reviewer_clean
                    .as_deref()
                    .is_some_and(|r| closed_agents.contains(r));
                let owner_opt = if t.status == SwarmTaskStatus::Doing
                    && !is_manual_acceptance_task(t)
                    && !t.assignee.as_deref().is_some_and(is_human_actor)
                    && assignee_closed
                {
                    let owner = assignee_clean.clone().unwrap_or_default();
                    t.status = SwarmTaskStatus::Todo;
                    returned_to_todo.push(t.key.clone());
                    t.escalated = false;
                    t.review_rounds = 0;
                    t.assignee = None;
                    t.stop_hook_hint = false;
                    t.updated_at = now;
                    t.history.push(FlowTaskEvent {
                        timestamp: now,
                        actor: "system".to_string(),
                        kind: "session_released".to_string(),
                        note: format!("执行会话 @{owner} 已关闭，自动释放回待办"),
                    });
                    released_note(&mut released, &owner, format!("#{} 释放回待办", t.key));
                    Some(owner)
                } else if t.status == SwarmTaskStatus::Review
                    && !is_manual_acceptance_task(t)
                    && (reviewer_closed
                        || closing_flight_reviewer.is_some()
                        || (reviewer_clean.is_none() && assignee_closed))
                {
                    let owner = reviewer_clean.clone()
                        .or(closing_flight_reviewer)
                        .or_else(|| assignee_clean.clone())
                        .unwrap_or_default();
                    t.status = SwarmTaskStatus::Todo;
                    returned_to_todo.push(t.key.clone());
                    t.escalated = false;
                    t.review_rounds = 0;
                    t.reviewer = None;
                    t.stop_hook_hint = false;
                    if assignee_closed && !t.assignee.as_deref().is_some_and(is_human_actor) {
                        t.assignee = None;
                    }
                    t.updated_at = now;
                    t.history.push(FlowTaskEvent {
                        timestamp: now,
                        actor: "system".to_string(),
                        kind: "session_released".to_string(),
                        note: format!("审查会话 @{owner} 已关闭，释放审查归属"),
                    });
                    released_note(&mut released, &owner, format!("#{} 释放审查归属", t.key));
                    Some(owner)
                } else if t.status == SwarmTaskStatus::Todo
                    && !t.assignee.as_deref().is_some_and(is_human_actor)
                    && assignee_closed
                {
                    let owner = assignee_clean.clone().unwrap_or_default();
                    t.assignee = None;
                    t.stop_hook_hint = false;
                    released_note(&mut released, &owner, format!("#{} 清理待办指派", t.key));
                    Some(owner)
                } else {
                    None
                };
                if owner_opt.is_some() {
                    overlay_dirty = true;
                }
            }
        }
        let mut released_circuit = false;
        for key in &returned_to_todo {
            Self::cancel_pending_code_reviews_locked(
                &self.arbiter_home,
                &self.pending_code_reviews,
                workspace_id,
                ws,
                CancelScope::TaskInvalidated {
                    change_key: change_key.to_string(),
                    task_key: key.clone(),
                },
                "任务随关闭会话释放回待办",
            );
            released_circuit |= ws
                .same_task_auto_hops
                .remove(&(change_key.to_string(), key.clone()))
                .is_some_and(|hops| hops >= MAX_SAME_TASK_REJECT_HOPS);
        }
        if !returned_to_todo.is_empty()
            && let Some(overlay) = ws.flow_overlays.get_mut(change_key)
        {
            for task in &mut overlay.tasks {
                if returned_to_todo.iter().any(|k| k == &task.key) {
                    task.clear_review_dispatch();
                }
            }
        }
        if released_circuit && ws.circuit_broken {
            ws.circuit_broken = false;
            ws.auto_hop_count = 0;
        }
        if overlay_dirty {
            self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        }
        (released, overlay_dirty)
    }

    /// 终止并从工作区移除指定终端（释放标签与队列，刷新持久化记录）
    pub fn close_terminal(&self, workspace_id: Uuid, agent_name: &str) -> bool {
        let mut removed = false;
        let mut inbox_removed = false;
        let mut to_kill: Vec<Arc<ManagedTerminal>> = Vec::new();
        if let Ok(mut map) = self.workspaces.lock()
            && let Some(ws_state) = map.get_mut(&workspace_id)
        {
            let agent_clean = agent_name.trim().trim_start_matches('@').to_string();
            ws_state.terminals.retain(|t| {
                if t.agent_name == agent_clean {
                    t.finish_close_preparation(true);
                    to_kill.push(t.clone());
                    removed = true;
                    false
                } else {
                    true
                }
            });
            if !self.is_workspace_restored(workspace_id) {
                let prev_len = ws_state.saved_terminals.as_ref().map(Vec::len);
                Self::remove_agent_from_saved_cache(
                    &self.arbiter_home,
                    workspace_id,
                    ws_state,
                    &agent_clean,
                );
                if ws_state.saved_terminals.as_ref().map(Vec::len) != prev_len {
                    removed = true;
                }
            }
            let mut dirty_overlays = HashSet::new();
            if removed {
                self.save_terminals_disk(workspace_id, ws_state);
                let cfg =
                    Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws_state);
                let skey = active_overlay_key(&cfg);
                let closed: HashSet<String> = [agent_clean.clone()].into_iter().collect();
                let (released, overlay_dirty) =
                    self.release_tasks_for_closed_agents_locked(workspace_id, ws_state, &skey, &closed);
                if overlay_dirty {
                    dirty_overlays.insert(skey);
                }
                let now = now_unix_ts();
                for (agent, notes) in released {
                    if notes.is_empty() {
                        continue;
                    }
                    Self::append_timeline_disk(
                        &self.arbiter_home,
                        &mut ws_state.timeline,
                        TimelineEvent {
                            timestamp: now,
                            workspace_id,
                            from: "system".to_string(),
                            to: agent.clone(),
                            from_label: Some("系统".to_string()),
                            to_label: None,
                            kind: "session_released".to_string(),
                            summary: format!(
                                "会话 @{agent} 已关闭，自动释放任务: {}",
                                notes.join("、")
                            ),
                        },
                    );
                }
            }
            let review_cancelled = Self::cancel_pending_code_reviews_locked_with_deferred_saves(
                &self.arbiter_home,
                &self.pending_code_reviews,
                workspace_id,
                ws_state,
                CancelScope::TerminalClosed { agent_name: agent_clean.clone() },
                "终端已关闭，已取消在途审查投递",
                Some(&mut dirty_overlays),
            );
            inbox_removed = ws_state.inboxes.remove(&agent_clean).is_some() || review_cancelled;
            inbox_removed |= ws_state.in_flight.remove(&agent_clean).is_some();
            ws_state.forced_deliveries.remove(&agent_clean);
            for key in dirty_overlays {
                Self::save_overlay_disk(
                    &self.arbiter_home,
                    workspace_id,
                    &key,
                    &ws_state.flow_overlays[&key],
                );
            }
            if removed || inbox_removed {
                Self::save_inboxes_disk_locked(&self.arbiter_home, workspace_id, ws_state);
            }
        }
        for t in to_kill {
            t.kill();
        }
        if removed || inbox_removed {
            self.notify_ui();
        }
        removed
    }

    /// 目录级一键批量关闭：单持 `workspaces` 锁、仅扫 `ws_state.terminals` 实时终端，
    /// 锁内按 `include_running` 二次复核实时状态防 TOCTOU 误杀；
    /// 单次落盘 + 锁外统一 kill PTY + 单次 `notify_ui`，绝不触碰 `sessions.json` 与原生 CLI 历史
    pub fn close_terminals_batch(
        &self,
        workspace_id: Uuid,
        candidates: &[Arc<ManagedTerminal>],
        include_running: bool,
    ) -> Result<Vec<(String, bool)>> {
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        let mut closed = Vec::new();
        let mut to_kill: Vec<Arc<ManagedTerminal>> = Vec::new();
        {
            let mut map = self
                .workspaces
                .lock()
                .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
            let Some(ws_state) = map.get_mut(&workspace_id) else {
                return Ok(Vec::new());
            };
            for term in &ws_state.terminals {
                if candidates.iter().any(|candidate| Arc::ptr_eq(term, candidate))
                    && let Some(running) = term.try_prepare_close(include_running)
                {
                    closed.push((term.agent_name.clone(), running));
                    to_kill.push(term.clone());
                }
            }
            if closed.is_empty() {
                return Ok(closed);
            }
            let remaining: Vec<_> = ws_state
                .terminals
                .iter()
                .filter(|term| !to_kill.iter().any(|closing| Arc::ptr_eq(term, closing)))
                .cloned()
                .collect();
            let next_focus = if to_kill.iter().any(|term| term.is_focused())
                && !remaining.iter().any(|term| term.is_focused())
            {
                remaining
                    .iter()
                    .find(|term| term.is_selected())
                    .or_else(|| remaining.first())
            } else {
                None
            };
            let snapshot = (|| {
                let mut saved = self.terminal_snapshot_base(workspace_id, ws_state)?;
                for term in &to_kill {
                    let host_id = term.host_terminal_id();
                    if let Some(i) = Self::find_saved_terminal(&saved, host_id, &term.agent_name) {
                        saved.remove(i);
                    }
                }
                self.write_terminals_snapshot(
                    workspace_id,
                    &remaining,
                    saved,
                    next_focus.map(|term| term.agent_name.as_str()),
                )
            })();
            match snapshot {
                Ok(entries) => {
                    ws_state.saved_terminals = Some(entries);
                    if let Some(term) = next_focus {
                        term.set_focused(true);
                        term.set_selected(true);
                    }
                }
                Err(err) => {
                    for term in &to_kill {
                        term.finish_close_preparation(false);
                    }
                    return Err(err);
                }
            }
            ws_state.terminals = remaining;
            let mut dirty_overlays = HashSet::new();
            let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws_state);
            let skey = active_overlay_key(&cfg);
            let closed_set: HashSet<String> = closed.iter().map(|(name, _)| name.clone()).collect();
            // 先按原归属释放，再取消闭端队列，避免取消时清空 reviewer 导致漏退待办。
            let (released, overlay_dirty) = self.release_tasks_for_closed_agents_locked(
                workspace_id,
                ws_state,
                &skey,
                &closed_set,
            );
            if overlay_dirty {
                dirty_overlays.insert(skey);
            }
            for (name, _) in &closed {
                Self::cancel_pending_code_reviews_locked_with_deferred_saves(
                    &self.arbiter_home,
                    &self.pending_code_reviews,
                    workspace_id,
                    ws_state,
                    CancelScope::TerminalClosed {
                        agent_name: name.clone(),
                    },
                    "终端已关闭，已取消在途审查投递",
                    Some(&mut dirty_overlays),
                );
                ws_state.inboxes.remove(name);
                ws_state.in_flight.remove(name);
                ws_state.forced_deliveries.remove(name);
            }
            for term in &to_kill {
                term.finish_close_preparation(true);
            }
            for key in dirty_overlays {
                Self::save_overlay_disk(
                    &self.arbiter_home, workspace_id, &key, &ws_state.flow_overlays[&key],
                );
            }
            let now = now_unix_ts();
            for (agent, notes) in released {
                if notes.is_empty() {
                    continue;
                }
                Self::append_timeline_disk(
                    &self.arbiter_home,
                    &mut ws_state.timeline,
                    TimelineEvent {
                        timestamp: now,
                        workspace_id,
                        from: "system".to_string(),
                        to: agent.clone(),
                        from_label: Some("系统".to_string()),
                        to_label: None,
                        kind: "session_released".to_string(),
                        summary: format!(
                            "会话 @{agent} 已关闭，自动释放任务: {}",
                            notes.join("、")
                        ),
                    },
                );
            }
            Self::save_inboxes_disk_locked(&self.arbiter_home, workspace_id, ws_state);
        }
        // 5. 锁外统一终止 PTY，仅触发 1 次 notify_ui
        for t in to_kill {
            t.kill();
        }
        if !closed.is_empty() {
            self.notify_ui();
        }
        Ok(closed)
    }

    /// 更新并落盘指定工作区终端列表（含激活焦点与标题）
    pub fn persist_workspace_terminals(&self, workspace_id: Uuid) {
        if let Ok(mut map) = self.workspaces.lock()
            && let Some(ws_state) = map.get_mut(&workspace_id)
        {
            self.save_terminals_disk(workspace_id, ws_state);
        }
    }

    /// 为未手动重命名（`custom_title.is_none()`）的派发会话设置自动中文标题（防后台探针覆写）
    pub fn set_terminal_auto_title(
        &self,
        workspace_id: Uuid,
        agent_name: &str,
        auto_title: String,
    ) -> bool {
        let clean = auto_title.trim().to_string();
        if clean.is_empty() {
            return false;
        }
        let changed = if let Ok(mut map) = self.workspaces.lock()
            && let Some(ws_state) = map.get_mut(&workspace_id)
            && let Some(term) = ws_state
                .terminals
                .iter()
                .find(|t| t.agent_name == agent_name)
                .cloned()
        {
            if term.custom_title().is_some() {
                return false;
            }
            let updated = term.set_auto_session_title(clean.clone());
            self.save_terminals_disk(workspace_id, ws_state);
            if term.provider_id != "shell"
                && let Some(sid) = term.session_id()
            {
                let rec = WorkspaceSessionRecord {
                    provider_id: term.provider_id.clone(),
                    session_id: sid,
                    title: clean,
                    custom_title: None,
                    auto_titled: true,
                    cwd: Some(term.cwd.clone()),
                    updated_at: now_unix().max(0) as u64,
                };
                self.upsert_session_record_in_state(workspace_id, ws_state, rec);
            }
            updated
        } else {
            false
        };
        if changed {
            self.notify_ui();
        }
        changed
    }

    /// 设置或清除终端自定义名称，并立即持久化；返回 (provider_id, session_id, cwd) 供联动改名
    pub fn set_terminal_custom_title(
        &self,
        workspace_id: Uuid,
        agent_name: &str,
        custom_title: Option<String>,
    ) -> Option<(String, Option<String>, PathBuf)> {
        let info = if let Ok(mut map) = self.workspaces.lock()
            && let Some(ws_state) = map.get_mut(&workspace_id)
            && let Some(term) = ws_state
                .terminals
                .iter()
                .find(|t| t.agent_name == agent_name)
                .cloned()
        {
            term.set_custom_title(custom_title.clone());
            let sid = term.session_id();
            let pid = term.provider_id.clone();
            let cwd = term.cwd.clone();
            self.save_terminals_disk(workspace_id, ws_state);
            if pid != "shell"
                && let Some(ref sid_val) = sid
            {
                if custom_title.is_none() {
                    let list = self.ensure_session_records_loaded(workspace_id, ws_state);
                    if let Some(existing) = list
                        .iter_mut()
                        .find(|r| r.provider_id == pid && r.session_id == *sid_val)
                    {
                        existing.custom_title = None;
                        existing.auto_titled = false;
                    }
                    self.save_session_records_disk(workspace_id, ws_state);
                } else {
                    let rec = WorkspaceSessionRecord {
                        provider_id: pid.clone(),
                        session_id: sid_val.clone(),
                        title: term.session_title().unwrap_or_default(),
                        custom_title,
                        auto_titled: term.auto_titled(),
                        cwd: Some(cwd.clone()),
                        updated_at: now_unix().max(0) as u64,
                    };
                    self.upsert_session_record_in_state(workspace_id, ws_state, rec);
                }
            }
            Some((pid, sid, cwd))
        } else {
            None
        };
        if info.is_some() {
            self.notify_ui();
        }
        info
    }

    /// 按需立即探测某个终端当前真实的 session_id（例如在用户重命名尚未完成自动回填的终端时）
    pub fn detect_terminal_session_now(
        &self,
        workspace_id: Uuid,
        agent_name: &str,
    ) -> Option<String> {
        let (provider_id, root_pid, cwd, spawned_unix, cur_sid, exclude_ids) = {
            let map = self.workspaces.lock().ok()?;
            let mut exclude = HashSet::new();
            for ws in map.values() {
                for t in &ws.terminals {
                    if let Some(sid) = t.session_id() {
                        exclude.insert(sid);
                    }
                }
            }
            let ws = map.get(&workspace_id)?;
            let term = ws.terminals.iter().find(|t| t.agent_name == agent_name)?;
            let cur = term.session_id();
            if let Some(c) = &cur {
                exclude.remove(c);
            }
            (
                term.provider_id.clone(),
                term.child_pid()?,
                term.cwd.clone(),
                term.spawned_unix,
                cur,
                exclude,
            )
        };
        if let Some(existing) = cur_sid {
            return Some(existing);
        }
        let mut sys = None;
        refresh_process_tree(&mut sys);
        let pids = sys
            .as_ref()
            .map(|s| collect_descendant_pids(root_pid, s))
            .unwrap_or_else(|| vec![root_pid]);
        let (sid, _) =
            detect_live_process_session(&provider_id, &pids, &cwd, spawned_unix, &exclude_ids)?;
        if let Ok(mut map) = self.workspaces.lock()
            && let Some(ws_state) = map.get_mut(&workspace_id)
            && let Some(term) = ws_state
                .terminals
                .iter()
                .find(|t| t.agent_name == agent_name)
                .cloned()
        {
            term.set_session_id(Some(sid.clone()));
            self.save_terminals_disk(workspace_id, ws_state);
            if provider_id != "shell" {
                let rec = WorkspaceSessionRecord {
                    provider_id,
                    session_id: sid.clone(),
                    title: term.session_title().unwrap_or_default(),
                    custom_title: term.custom_title(),
                    auto_titled: term.auto_titled(),
                    cwd: Some(term.cwd.clone()),
                    updated_at: now_unix().max(0) as u64,
                };
                self.upsert_session_record_in_state(workspace_id, ws_state, rec);
            }
        }
        Some(sid)
    }

    /// 当会话被重命名后，同步刷新所有挂载该会话的终端与记录标题（原生不支持改名时锁定 custom_title）
    pub fn sync_terminal_session_by_id(
        &self,
        provider_id: &str,
        session_id: &str,
        new_title: &str,
        pin_custom_title: bool,
    ) {
        let mut changed = false;
        if let Ok(mut map) = self.workspaces.lock() {
            let mut dirty_ws = Vec::new();
            for (ws_id, ws_state) in map.iter_mut() {
                let mut ws_dirty = false;
                for term in &ws_state.terminals {
                    if term.provider_id == provider_id
                        && term.session_id().as_deref() == Some(session_id)
                    {
                        term.set_session_title(Some(new_title.to_string()));
                        if pin_custom_title || term.custom_title().is_some() {
                            term.set_custom_title(Some(new_title.to_string()));
                        }
                        ws_dirty = true;
                        changed = true;
                    }
                }
                if ws_dirty {
                    dirty_ws.push(*ws_id);
                }
            }
            for ws_id in dirty_ws {
                if let Some(ws_state) = map.get_mut(&ws_id) {
                    self.save_terminals_disk(ws_id, ws_state);
                }
            }
            for (ws_id, ws_state) in map.iter_mut() {
                let updated = {
                    let list = self.ensure_session_records_loaded(*ws_id, ws_state);
                    let mut touched = false;
                    for r in list.iter_mut() {
                        if r.provider_id == provider_id && r.session_id == session_id {
                            r.title = new_title.to_string();
                            if pin_custom_title || r.custom_title.is_some() {
                                r.custom_title = Some(new_title.to_string());
                            }
                            touched = true;
                        }
                    }
                    touched
                };
                if updated {
                    self.save_session_records_disk(*ws_id, ws_state);
                    changed = true;
                }
            }
        }
        if changed {
            self.notify_ui();
        }
    }

    pub fn workspace_terminals(&self, workspace_id: Uuid) -> Vec<Arc<ManagedTerminal>> {
        self.workspaces
            .lock()
            .ok()
            .and_then(|m| m.get(&workspace_id).map(|w| w.terminals.clone()))
            .unwrap_or_default()
    }

    pub fn list_peers(&self, workspace_id: Uuid) -> Vec<PeerInfo> {
        self.workspaces
            .lock()
            .ok()
            .and_then(|m| {
                m.get(&workspace_id).map(|w| {
                    w.terminals
                        .iter()
                        .map(|t| PeerInfo {
                            agent_name: t.agent_name.clone(),
                            display_title: t.display_title(),
                            role: t.role.clone(),
                            provider_id: t.provider_id.clone(),
                            provider_name: t.provider_name.clone(),
                            model: t.model(),
                            phase_tag: t.phase_tag(),
                            state: t.agent_state(),
                            queued_messages: w
                                .inboxes
                                .get(&t.agent_name)
                                .map(VecDeque::len)
                                .unwrap_or(0),
                            waiting_user_cooldown: t.is_waiting_cooldown(),
                        })
                        .collect()
                })
            })
            .unwrap_or_default()
    }

    pub fn workspace_aggregated_state(&self, workspace_id: Uuid) -> WorkspaceAggregatedState {
        let Ok(map) = self.workspaces.lock() else {
            return WorkspaceAggregatedState::None;
        };
        let Some(ws) = map.get(&workspace_id) else {
            return WorkspaceAggregatedState::None;
        };
        let mut has_idle = false;
        let mut has_busy = false;
        for t in &ws.terminals {
            match t.agent_state() {
                AgentState::WaitingApproval => return WorkspaceAggregatedState::WaitingApproval,
                AgentState::Busy | AgentState::Starting => has_busy = true,
                AgentState::Idle => has_idle = true,
                AgentState::Exited => {}
            }
        }
        if has_busy {
            WorkspaceAggregatedState::Busy
        } else if has_idle {
            WorkspaceAggregatedState::Idle
        } else {
            WorkspaceAggregatedState::None
        }
    }

    pub fn any_busy(&self) -> bool {
        self.workspaces.lock().ok().is_some_and(|m| {
            m.values().any(|ws| {
                ws.terminals.iter().any(|t| {
                    matches!(
                        t.agent_state(),
                        AgentState::Busy | AgentState::WaitingApproval
                    )
                })
            })
        })
    }

    pub fn is_circuit_broken(&self, workspace_id: Uuid) -> bool {
        self.workspaces
            .lock()
            .ok()
            .and_then(|m| m.get(&workspace_id).map(|w| w.circuit_broken))
            .unwrap_or(false)
    }

    pub fn timeline_events(&self, workspace_id: Uuid) -> Vec<TimelineEvent> {
        self.workspaces
            .lock()
            .ok()
            .and_then(|m| m.get(&workspace_id).map(|w| w.timeline.clone()))
            .unwrap_or_default()
    }

    /// 人类手动往某终端发指令/敲回车后重置防死循环跳数
    pub fn record_human_submit(&self, workspace_id: Uuid) {
        if let Ok(mut map) = self.workspaces.lock()
            && let Some(ws) = map.get_mut(&workspace_id)
        {
            Self::reset_auto_hop_locked(&self.arbiter_home, workspace_id, ws);
        }
    }

    pub fn reset_circuit_breaker(&self, workspace_id: Uuid) {
        self.record_human_submit(workspace_id);
        self.notify_ui();
    }

    pub fn pending_submission_review_agents(&self, workspace_id: Uuid) -> Vec<String> {
        let Ok(map) = self.workspaces.lock() else { return Vec::new() };
        let Some(ws) = map.get(&workspace_id) else { return Vec::new() };
        let mut agents: Vec<_> = ws.inboxes.iter()
            .filter(|(_, queue)| queue.front().is_some_and(|message| message.submission_uncertain))
            .map(|(name, _)| name.clone())
            .collect();
        agents.sort();
        agents
    }

    pub fn pending_submission_review_message(
        &self,
        workspace_id: Uuid,
        agent_name: &str,
    ) -> Option<String> {
        let map = self.workspaces.lock().ok()?;
        let message = map.get(&workspace_id)?.inboxes.get(agent_name)?.front()?;
        message.submission_uncertain.then(|| message.content.clone())
    }

    /// 用户已在终端检查草稿，移除待确认记录并继续处理后续消息。
    pub fn resolve_pending_submission(&self, workspace_id: Uuid, agent_name: &str) -> Result<bool> {
        let mut map = self.workspaces.lock().map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let Some(ws) = map.get_mut(&workspace_id) else { return Ok(false) };
        let Some(queue) = ws.inboxes.get_mut(agent_name) else { return Ok(false) };
        let Some(message) = queue.pop_front_if(|message| message.submission_uncertain) else {
            return Ok(false);
        };
        if !Self::save_inboxes_disk_locked(&self.arbiter_home, workspace_id, ws) {
            ws.inboxes.entry(agent_name.to_string()).or_default().push_front(message);
            bail!("无法保存待确认消息的处理结果，原消息仍在队首");
        }
        Self::append_timeline_disk(
            &self.arbiter_home,
            &mut ws.timeline,
            TimelineEvent {
                timestamp: now_unix(),
                workspace_id,
                from: "user".to_string(),
                to: agent_name.to_string(),
                from_label: None,
                to_label: format_actor_label(&ws.terminals, agent_name),
                kind: "submission_review_resolved".to_string(),
                summary: summarize(&message.content),
            },
        );
        if matches!(message.delivery_meta, Some(PendingDeliveryMeta::DesignCritic(_))) {
            let queued: HashSet<u64> = ws
                .inboxes
                .values()
                .flatten()
                .chain(ws.in_flight.values().map(|f| &f.message))
                .filter_map(|m| match &m.delivery_meta {
                    Some(PendingDeliveryMeta::DesignCritic(d)) => Some(d.dispatch_id),
                    _ => None,
                })
                .collect();
            self.clear_orphaned_pending_critic_locked(workspace_id, ws, &queued);
        }
        drop(map);
        self.notify_ui();
        Ok(true)
    }

    /// 人工显式确认草稿已清理干净，解除 `draft_dirty_needs_manual_check` 锁定（严禁普通按键或一键重发自动清锁）
    pub fn clear_terminal_draft_dirty_lock(&self, workspace_id: Uuid, agent_name: &str) -> bool {
        let clean = agent_name.trim().trim_start_matches('@');
        let cleared = if let Ok(map) = self.workspaces.lock()
            && let Some(ws) = map.get(&workspace_id)
            && let Some(term) = ws.terminals.iter().find(|t| t.agent_name == clean)
        {
            term.clear_draft_dirty_lock()
        } else {
            false
        };
        if cleared {
            self.notify_ui();
        }
        cleared
    }

    /// 人类确认投递排队消息，由后台逐条提交。
    pub fn flush_pending_cooldown(&self, workspace_id: Uuid, agent_name: &str) -> Result<usize> {
        let mut map = self.workspaces.lock().map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let Some(ws) = map.get_mut(&workspace_id) else {
            return Ok(0);
        };
        let Some(term) = ws.terminals.iter()
            .find(|term| term.agent_name == agent_name && term.is_alive())
        else {
            return Ok(0);
        };
        if term.is_draft_dirty_needs_manual_check() {
            bail!("终端 @{agent_name} 草稿状态待人工确认，请先确认草稿干净并解除锁定后再发送");
        }
        let count = ws.inboxes.get(agent_name)
            .filter(|queue| queue.front().is_none_or(|message| !message.submission_uncertain))
            .map_or(0, |queue| queue.iter().filter(|m| !m.pending_overlay_commit).count());
        if count > 0 {
            ws.forced_deliveries.insert(agent_name.to_string(), count);
        }
        term.set_waiting_cooldown(false);
        drop(map);
        self.notify_ui();
        Ok(count)
    }

    /// 授权后台立即投递下一条队列消息，连续按键仍由同一终端串行提交。
    pub fn force_deliver_next_queued(&self, workspace_id: Uuid, agent_name: &str) -> Result<bool> {
        let clean = agent_name.trim().trim_start_matches('@');
        let mut map = self.workspaces.lock().map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let Some(ws) = map.get_mut(&workspace_id) else { return Ok(false) };
        if ws.terminals.iter().any(|t| t.agent_name == clean && t.is_draft_dirty_needs_manual_check()) {
            bail!("终端 @{clean} 草稿状态待人工确认，请先确认草稿干净并解除锁定后再发送");
        }
        let count = ws.inboxes.get(clean)
            .filter(|queue| queue.front().is_none_or(|message| !message.submission_uncertain))
            .map_or(0, |queue| queue.iter().filter(|m| !m.pending_overlay_commit).count());
        if count == 0
            || !ws.terminals.iter().any(|term| {
                term.agent_name == clean && term.is_alive() && !term.is_awaiting_initial_ready()
            })
        {
            return Ok(false);
        }
        let forced = ws.forced_deliveries.entry(clean.to_string()).or_default();
        if *forced >= count {
            return Ok(false);
        }
        *forced += 1;
        drop(map);
        self.notify_ui();
        Ok(true)
    }

    fn validate_critic_dispatch_locked(
        arbiter_home: &PathBuf,
        ws_id: Uuid,
        ws: &mut WorkspaceSwarmState,
        disp: &ActiveCriticDispatch,
    ) -> bool {
        let cfg = Self::ensure_flow_config_locked(arbiter_home, ws_id, ws);
        if disp.workspace_id != ws_id || active_overlay_key(&cfg) != disp.change_key {
            return false;
        }
        let bind_gen = cfg.flow_bind_gen.max(ws.flow_bind_gen);
        if bind_gen != disp.bind_gen {
            return false;
        }
        let overlay = Self::ensure_overlay_locked(arbiter_home, ws_id, ws, &disp.change_key);
        if overlay.design_sync_in_progress
            || crate::flow::critic_version(overlay) != disp.proposal_version
            || overlay.design_revision != disp.design_revision
        {
            return false;
        }
        overlay.active_critic_dispatch.as_ref().is_some_and(|p| {
            p.dispatch_id == disp.dispatch_id
                && p.state == CriticDispatchState::PendingCommit
                && p.agent_name == disp.agent_name
                && p.change_key == disp.change_key
                && p.proposal_version == disp.proposal_version
                && p.design_revision == disp.design_revision
                && p.bind_gen == disp.bind_gen
        })
    }

    /// 将仍处于 `Queued`/`InFlight` 的审查派发落盘为 `Failed`（reviewer 清零，写 history 与协同时间线）；
    /// `did`/`expected` 任一不匹配、任务已 `Delivered`、人工验收或已升级时空操作
    #[allow(clippy::too_many_arguments)]
    fn mark_review_dispatch_failed_locked(
        arbiter_home: &PathBuf,
        ws_id: Uuid,
        ws: &mut WorkspaceSwarmState,
        change_key: &str,
        task_key: &str,
        did: Option<&str>,
        expected: Option<(u32, u32)>,
        reason: &str,
        save_overlay: bool,
        allow_delivered: bool,
    ) -> bool {
        let now = now_unix_ts();
        let clean_reason = reason.trim();
        let note = if clean_reason.is_empty() {
            "等待审查（未自动投递）".to_string()
        } else {
            format!("等待审查（未自动投递）：{clean_reason}")
        };
        let summary = {
            let overlay = Self::ensure_overlay_locked(arbiter_home, ws_id, ws, change_key);
            let Some(task) = overlay.tasks.iter_mut().find(|t| t.key == task_key) else {
                return false;
            };
            if task.status != SwarmTaskStatus::Review
                || is_manual_acceptance_task(task)
                || task.escalated
                || (task.review_dispatch_state == ReviewDispatchState::Delivered && !allow_delivered)
                || expected.is_some_and(|(rev, rounds)| {
                    task.revision != rev || task.review_rounds != rounds
                })
                || did.is_some_and(|did| {
                    task.active_review_dispatch_id.as_deref() != Some(did)
                        || matches!(
                            task.review_dispatch_state,
                            ReviewDispatchState::Idle | ReviewDispatchState::Failed
                        )
                })
            {
                return false;
            }
            task.reviewer = None;
            task.clear_review_dispatch();
            task.review_dispatch_state = ReviewDispatchState::Failed;
            task.review_dispatch_note = clean_reason.to_string();
            task.updated_at = now;
            task.history.push(FlowTaskEvent {
                timestamp: now,
                actor: "system".to_string(),
                kind: "review_pending_undelivered".to_string(),
                note: note.clone(),
            });
            let summary = format!("#{} {} {note}", task.key, task.title);
            if save_overlay {
                let snap = overlay.clone();
                if let Err(e) = Self::write_overlay_disk(arbiter_home, ws_id, change_key, &snap) {
                    eprintln!("[arbiter-swarm] 写入审查 Failed 状态失败: {e:#}");
                }
            }
            summary
        };
        Self::append_timeline_disk(
            arbiter_home,
            &mut ws.timeline,
            TimelineEvent {
                timestamp: now,
                workspace_id: ws_id,
                from: "system".to_string(),
                to: "board".to_string(),
                from_label: Some("系统".to_string()),
                to_label: Some("看板审查区".to_string()),
                kind: "review_pending_undelivered".to_string(),
                summary,
            },
        );
        true
    }

    /// 统一清理第一层 `pending_code_reviews` 与第二层 `ws.inboxes` 中未被领取的审查/挑刺包并条件回滚（绝不清空普通派发队列）；
    /// 已被后台线程领取（`in_flight`）的包无法撤回。审查包失败重投前由 `finish_inbox_delivery` 复核任务仍为 Review 且令牌一致，否则丢弃
    fn cancel_pending_code_reviews_locked(
        arbiter_home: &PathBuf,
        pending_code_reviews: &Mutex<Vec<PendingCodeReviewRequest>>,
        ws_id: Uuid,
        ws: &mut WorkspaceSwarmState,
        scope: CancelScope,
        reason: &str,
    ) -> bool {
        Self::cancel_pending_code_reviews_locked_with_deferred_saves(
            arbiter_home, pending_code_reviews, ws_id, ws, scope, reason, None,
        )
    }

    fn cancel_pending_code_reviews_locked_with_deferred_saves(
        arbiter_home: &PathBuf,
        pending_code_reviews: &Mutex<Vec<PendingCodeReviewRequest>>,
        ws_id: Uuid,
        ws: &mut WorkspaceSwarmState,
        scope: CancelScope,
        reason: &str,
        mut dirty_overlays: Option<&mut HashSet<String>>,
    ) -> bool {
        let mut changed = false;
        // (change_key, task_key, review_dispatch_id)
        let mut rollback_targets: Vec<(String, String, String, bool)> = Vec::new();
        let pending_matches = |change: &str, task: &str, is_auto: bool| match &scope {
            CancelScope::ExternalCodeReviewDisabled => true,
            CancelScope::ChangeSwitched { new_change_key } => change != new_change_key,
            CancelScope::ColdStartTimedOut { .. } | CancelScope::TerminalClosed { .. } => false,
            CancelScope::TaskInvalidated { change_key, task_key } => change == change_key && task == task_key,
            CancelScope::CircuitBroken => is_auto,
        };
        // 1. 第一层待后台拉起队列
        if let Ok(mut pending) = pending_code_reviews.lock() {
            pending.retain(|req| {
                if req.workspace_id != ws_id
                    || !pending_matches(&req.change_key, &req.task_key, req.is_auto)
                {
                    return true;
                }
                changed = true;
                if !matches!(scope, CancelScope::TaskInvalidated { .. }) {
                    rollback_targets.push((
                        req.change_key.clone(),
                        req.task_key.clone(),
                        req.review_dispatch_id.clone(),
                        false,
                    ));
                }
                false
            });
        }

        // 2. 第二层 ws.inboxes（严格保护普通队列；仅清理命中的审查/挑刺结构化包）
        let did_owner: HashMap<String, (String, String)> = ws
            .flow_overlays
            .iter()
            .flat_map(|(change, overlay)| {
                overlay.tasks.iter().filter_map(move |t| {
                    t.active_review_dispatch_id
                        .clone()
                        .map(|did| (did, (change.clone(), t.key.clone())))
                })
            })
            .collect();
        let inbox_keys: Vec<String> = ws.inboxes.keys().cloned().collect();
        for inbox_agent in inbox_keys {
            let Some(q) = ws.inboxes.get_mut(&inbox_agent) else {
                continue;
            };
            let mut next_q = VecDeque::with_capacity(q.len());
            let mut eligible = 0;
            while let Some(msg) = q.pop_front() {
                let mut rollback = None;
                let drop_msg = if let Some(did) = msg.review_dispatch_id.as_ref() {
                    let (change, task) = did_owner.get(did).cloned().unwrap_or_default();
                    let hit = match &scope {
                        CancelScope::ExternalCodeReviewDisabled | CancelScope::CircuitBroken => {
                            msg.is_auto_hop
                        }
                        CancelScope::ChangeSwitched { new_change_key } => change != *new_change_key,
                        CancelScope::ColdStartTimedOut { agent_name } => {
                            inbox_agent == *agent_name && msg.is_auto_hop
                        }
                        CancelScope::TerminalClosed { agent_name } => inbox_agent == *agent_name,
                        CancelScope::TaskInvalidated { change_key, task_key } => {
                            change == *change_key && task == *task_key
                        }
                    };
                    if hit
                        && !change.is_empty()
                        && !matches!(scope, CancelScope::TaskInvalidated { .. })
                    {
                        rollback = Some((change, task, did.clone(), true));
                    }
                    hit
                } else {
                    match (&scope, &msg.delivery_meta) {
                        (
                            CancelScope::ChangeSwitched { new_change_key },
                            Some(PendingDeliveryMeta::DesignCritic(disp)),
                        ) => disp.change_key != *new_change_key,
                        (
                            CancelScope::TerminalClosed { agent_name },
                            Some(PendingDeliveryMeta::DesignCritic(_)),
                        ) => inbox_agent == *agent_name,
                        _ => false,
                    }
                };
                if drop_msg {
                    changed = true;
                    rollback_targets.extend(rollback);
                    if !msg.pending_overlay_commit
                        && let Some(count) = ws.forced_deliveries.get_mut(&inbox_agent)
                        && eligible < *count
                    {
                        *count -= 1;
                        if *count == 0 {
                            ws.forced_deliveries.remove(&inbox_agent);
                        }
                    }
                } else {
                    if !msg.pending_overlay_commit {
                        eligible += 1;
                    }
                    next_q.push_back(msg);
                }
            }
            *q = next_q;
        }

        for (change_key, task_key, did, allow_delivered) in rollback_targets {
            if Self::mark_review_dispatch_failed_locked(
                arbiter_home,
                ws_id,
                ws,
                &change_key,
                &task_key,
                Some(&did),
                None,
                reason,
                dirty_overlays.is_none(),
                allow_delivered,
            ) && let Some(dirty) = dirty_overlays.as_deref_mut()
            {
                dirty.insert(change_key);
            }
        }

        changed
    }

    /// 统一工作区熔断触发：置 `circuit_broken = true` 并清理全工作区自动审查包（绝不清空普通派发队列）
    fn trigger_circuit_break_locked(
        arbiter_home: &PathBuf,
        pending_code_reviews: &Mutex<Vec<PendingCodeReviewRequest>>,
        ws_id: Uuid,
        ws: &mut WorkspaceSwarmState,
        reason: &str,
    ) {
        ws.circuit_broken = true;
        Self::cancel_pending_code_reviews_locked(
            arbiter_home,
            pending_code_reviews,
            ws_id,
            ws,
            CancelScope::CircuitBroken,
            reason,
        );
        Self::save_inboxes_disk_locked(arbiter_home, ws_id, ws);
    }

    /// 后台提交得到结果后，提交时间线或将消息原样放回队首。
    fn finish_inbox_delivery(&self, term: &ManagedTerminal, outcome: Result<InboxWriteStatus>) {
        if let Err(error) = &outcome {
            eprintln!("[arbiter-swarm] 向 @{} 投递失败: {error:#}", term.agent_name);
        }
        let Ok(mut map) = self.workspaces.lock() else { return };
        let workspace_id = term.workspace_id();
        let Some(ws) = map.get_mut(&workspace_id) else { return };
        let name = &term.agent_name;
        if !ws.in_flight.get(name).is_some_and(|item| item.terminal_id == term.terminal_instance_id()) {
            return;
        }
        let Some(in_flight) = ws.in_flight.remove(name) else { return };
        let mut message = in_flight.message;
        let critic_meta = message.delivery_meta.clone();
        if let Ok(status @ (InboxWriteStatus::Confirmed | InboxWriteStatus::SentWithoutAck)) = outcome {
            if in_flight.count_auto_hop {
                ws.auto_hop_count += 1;
            }
            let from_label = message.from_label.or_else(|| format_actor_label(&ws.terminals, &message.from));
            let to_label = format_actor_label(&ws.terminals, name);
            Self::append_timeline_disk(
                &self.arbiter_home,
                &mut ws.timeline,
                TimelineEvent {
                    timestamp: now_unix(),
                    workspace_id,
                    from: message.from,
                    to: name.clone(),
                    from_label,
                    to_label,
                    kind: if matches!(status, InboxWriteStatus::SentWithoutAck) {
                        "sent_without_pty_ack".to_string()
                    } else if message.delivery_kind.is_empty() {
                        "delivered".to_string()
                    } else {
                        message.delivery_kind
                    },
                    summary: summarize(&message.content),
                },
            );
            if let Some(PendingDeliveryMeta::DesignCritic(disp)) = critic_meta {
                if Self::validate_critic_dispatch_locked(&self.arbiter_home, workspace_id, ws, &disp) {
                    let overlay = Self::ensure_overlay_locked(
                        &self.arbiter_home,
                        workspace_id,
                        ws,
                        &disp.change_key,
                    );
                    if let Some(p) = overlay.active_critic_dispatch.as_mut()
                        && p.dispatch_id == disp.dispatch_id
                        && p.state == CriticDispatchState::PendingCommit
                    {
                        p.state = CriticDispatchState::Committed;
                        let snap = overlay.clone();
                        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &disp.change_key, &snap);
                    }
                }
                self.mark_workspace_spec_dirty_locked(workspace_id, ws);
            }
        } else {
            let review_still_current = message.review_dispatch_id.as_ref().is_none_or(|did| {
                ws.flow_overlays.values().any(|overlay| {
                    overlay.tasks.iter().any(|task| {
                        task.status == SwarmTaskStatus::Review
                            && task.active_review_dispatch_id.as_deref() == Some(did.as_str())
                    })
                })
            });
            if !review_still_current {
                eprintln!(
                    "[arbiter-swarm] 丢弃 @{name} 的失效审查包（任务已不是本轮 Review）"
                );
            } else {
                if let Ok(InboxWriteStatus::SubmissionUncertain(error)) = outcome {
                    if let Some(error) = error {
                        eprintln!("[arbiter-swarm] 向 @{name} 写入正文后无法确认提交: {error:#}");
                    }
                    message.submission_uncertain = true;
                    let to_label = format_actor_label(&ws.terminals, name);
                    Self::append_timeline_disk(
                        &self.arbiter_home,
                        &mut ws.timeline,
                        TimelineEvent {
                            timestamp: now_unix(),
                            workspace_id,
                            from: message.from.clone(),
                            to: name.clone(),
                            from_label: message.from_label.clone(),
                            to_label,
                            kind: "submission_uncertain".to_string(),
                            summary: summarize(&message.content),
                        },
                    );
                }
                ws.inboxes.entry(name.clone()).or_default().push_front(message);
                ws.forced_deliveries.remove(name);
            }
        }
        Self::save_inboxes_disk_locked(&self.arbiter_home, workspace_id, ws);
        drop(map);
        self.notify_ui();
    }

    /// 共用投递入口，先持久化，后台根据终端状态投递。
    fn deliver_or_enqueue_locked(
        arbiter_home: &Path,
        ws_id: Uuid,
        ws: &mut WorkspaceSwarmState,
        target: &str,
        from: &str,
        payload: String,
        delivered_kind: &str,
        is_auto_hop: bool,
    ) -> Result<()> {
        Self::deliver_or_enqueue_checked_locked(
            arbiter_home, ws_id, ws, target, from, payload, delivered_kind, is_auto_hop, None, None, None,
        )
    }

    /// `review_did` 为 `Some` 时入队包带 `pending_overlay_commit = true`，且 `inboxes.json` 落盘失败就撤回并报错
    fn deliver_or_enqueue_checked_locked(
        arbiter_home: &Path,
        ws_id: Uuid,
        ws: &mut WorkspaceSwarmState,
        target: &str,
        from: &str,
        payload: String,
        delivered_kind: &str,
        is_auto_hop: bool,
        review_did: Option<&str>,
        delivery_meta: Option<PendingDeliveryMeta>,
        pre_compact_slot: Option<StageSlot>,
    ) -> Result<()> {
        #[cfg(test)]
        if std::mem::take(&mut ws.fail_next_delivery) {
            bail!("模拟 PTY 注入失败");
        }
        let clean = target.trim().trim_start_matches('@');
        let term = ws.terminals.iter()
            .find(|term| term.agent_name == clean && term.is_alive())
            .with_context(|| format!("工作区中未找到在线终端 @{clean}"))?;
        let from_label = format_actor_label(&ws.terminals, from);
        let to_label = format_actor_label(&ws.terminals, clean);
        let queue = ws.inboxes.entry(clean.to_string()).or_default();
        if is_human_actor(from)
            && term.agent_state() == AgentState::Busy
            && queue.is_empty()
            && !ws.in_flight.contains_key(clean)
            && !term.is_in_stop_idle_grace()
            && !term.is_awaiting_initial_ready()
        {
            ws.forced_deliveries.insert(clean.to_string(), 1);
        }
        if is_auto_hop && ws.auto_hop_count >= MAX_AUTO_HOPS {
            ws.circuit_broken = true;
        }
        if term.is_in_user_typing_cooldown() {
            term.set_waiting_cooldown(true);
        }
        let summary = summarize(&payload);
        queue.push_back(PendingMessage {
            from: from.to_string(),
            from_header: format_sender_header(&ws.terminals, from),
            from_label: from_label.clone(),
            content: payload,
            is_auto_hop,
            delivery_kind: delivered_kind.to_string(),
            submission_uncertain: false,
            review_dispatch_id: review_did.map(str::to_string),
            pending_overlay_commit: review_did.is_some(),
            delivery_meta,
            pre_compact_slot,
        });
        let saved = Self::save_inboxes_disk_locked(arbiter_home, ws_id, ws);
        if review_did.is_some() && !saved {
            if let Some(q) = ws.inboxes.get_mut(clean) {
                q.pop_back();
            }
            bail!("待投递队列 inboxes.json 落盘失败，审查包未入队");
        }
        Self::append_timeline_disk(
            arbiter_home,
            &mut ws.timeline,
            TimelineEvent {
                timestamp: now_unix(),
                workspace_id: ws_id,
                from: from.to_string(),
                to: clean.to_string(),
                from_label,
                to_label,
                kind: "queued".to_string(),
                summary,
            },
        );
        Ok(())
    }

    /// 共享内部投递入口：先持久化入队，由后台巡检按终端状态投递；
    /// `delivery_meta` 为挑刺派发身份，`pre_compact_slot` 为领取时复用空闲终端前的预紧缩槽位
    #[allow(clippy::too_many_arguments)]
    fn deliver_or_enqueue_with_meta_locked(
        &self,
        ws_id: Uuid,
        ws: &mut WorkspaceSwarmState,
        target: &str,
        from: &str,
        payload: String,
        delivered_kind: &str,
        is_auto_hop: bool,
        delivery_meta: Option<PendingDeliveryMeta>,
        pre_compact_slot: Option<StageSlot>,
    ) -> Result<()> {
        Self::deliver_or_enqueue_checked_locked(
            &self.arbiter_home,
            ws_id,
            ws,
            target,
            from,
            payload,
            delivered_kind,
            is_auto_hop,
            None,
            delivery_meta,
            pre_compact_slot,
        )
    }

    /// 后台系统指令派发入口（不重置熔断计数，亦不计入 `is_auto_hop`）
    pub fn dispatch_system_message(
        &self,
        workspace_id: Uuid,
        target: &str,
        message: String,
    ) -> Result<()> {
        self.dispatch_system_message_with_pre_compact(workspace_id, target, message, None)
    }

    /// 后台系统指令派发入口（支持复用空闲终端前按阶段槽位触发预紧缩）
    pub fn dispatch_system_message_with_pre_compact(
        &self,
        workspace_id: Uuid,
        target_agent: &str,
        content: String,
        pre_compact_slot: Option<StageSlot>,
    ) -> Result<()> {
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map
            .get_mut(&workspace_id)
            .with_context(|| format!("工作区 {workspace_id} 尚无活跃终端"))?;
        self.deliver_or_enqueue_with_meta_locked(
            workspace_id,
            ws,
            target_agent,
            "system",
            content,
            "system_dispatch",
            false,
            None,
            pre_compact_slot,
        )?;
        drop(map);
        self.notify_ui();
        Ok(())
    }

    fn ensure_board_loaded(&self, ws_id: Uuid, ws: &mut WorkspaceSwarmState) {
        if ws.board.is_none() {
            let path = self
                .arbiter_home
                .join("workspaces")
                .join(ws_id.to_string())
                .join("board.json");
            let loaded = fs::read_to_string(path)
                .ok()
                .and_then(|raw| serde_json::from_str::<WorkspaceBoard>(&raw).ok())
                .unwrap_or_default();
            ws.board = Some(loaded);
        }
    }

    fn save_board_disk(&self, ws_id: Uuid, board: &WorkspaceBoard) {
        let dir = self.arbiter_home.join("workspaces").join(ws_id.to_string());
        let _ = fs::create_dir_all(&dir);
        if let Ok(raw) = serde_json::to_string_pretty(board) {
            let _ = fs::write(dir.join("board.json"), raw);
        }
    }

    /// 获取工作区共享协同看板（含总目标与全部任务）
    pub fn workspace_board(&self, workspace_id: Uuid) -> WorkspaceBoard {
        let Ok(mut map) = self.workspaces.lock() else {
            return WorkspaceBoard::default();
        };
        let ws = map.entry(workspace_id).or_default();
        self.ensure_board_loaded(workspace_id, ws);
        ws.board.clone().unwrap_or_default()
    }

    pub fn set_workspace_goal(&self, workspace_id: Uuid, goal: String) {
        if let Ok(mut map) = self.workspaces.lock() {
            let ws = map.entry(workspace_id).or_default();
            self.ensure_board_loaded(workspace_id, ws);
            if let Some(board) = ws.board.as_mut() {
                board.goal = goal;
                let snapshot = board.clone();
                self.save_board_disk(workspace_id, &snapshot);
            }
        }
        self.notify_ui();
    }

    pub fn set_auto_review_handoff(&self, workspace_id: Uuid, enabled: bool) {
        if let Ok(mut map) = self.workspaces.lock() {
            let ws = map.entry(workspace_id).or_default();
            self.ensure_board_loaded(workspace_id, ws);
            if let Some(board) = ws.board.as_mut() {
                board.auto_review_handoff = enabled;
                let snapshot = board.clone();
                self.save_board_disk(workspace_id, &snapshot);
            }
        }
        self.notify_ui();
    }

    /// 创建协同任务并可选自动唤醒指派目标 Agent
    pub fn add_board_task(
        &self,
        workspace_id: Uuid,
        creator: &str,
        title: String,
        assignee: Option<String>,
        reviewer: Option<String>,
        auto_dispatch: bool,
    ) -> Result<SwarmTask> {
        let clean_title = title.trim().to_string();
        if clean_title.is_empty() {
            bail!("任务标题不能为空");
        }
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        self.ensure_board_loaded(workspace_id, ws);

        // 若未指定指派人，按在线 Coder/Worker/首终端自动选取；未指定审查人则优先选在线 Reviewer
        let pick_role = |wanted: &str, exclude: Option<&str>| -> Option<String> {
            ws.terminals
                .iter()
                .find(|t| {
                    t.is_alive() && t.role == wanted && exclude.is_none_or(|ex| t.agent_name != ex)
                })
                .map(|t| t.agent_name.clone())
        };

        let resolved_assignee = assignee
            .map(|s| s.trim().trim_start_matches('@').to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| pick_role("coder", None))
            .or_else(|| pick_role("worker", None));
        let resolved_reviewer = reviewer
            .map(|s| s.trim().trim_start_matches('@').to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| pick_role("reviewer", resolved_assignee.as_deref()));

        let goal_text;
        let task = {
            let board = ws.board.get_or_insert_with(WorkspaceBoard::default);
            let id = board.next_task_id.max(1);
            board.next_task_id = id + 1;
            goal_text = board.goal.clone();
            let item = SwarmTask {
                id,
                title: clean_title.clone(),
                assignee: resolved_assignee.clone(),
                reviewer: resolved_reviewer.clone(),
                creator: creator.trim().trim_start_matches('@').to_string(),
                status: if auto_dispatch && resolved_assignee.is_some() {
                    SwarmTaskStatus::Doing
                } else {
                    SwarmTaskStatus::Todo
                },
                note: String::new(),
                updated_at: now_unix(),
            };
            board.tasks.push(item.clone());
            let snapshot = board.clone();
            self.save_board_disk(workspace_id, &snapshot);
            item
        };

        if auto_dispatch && let Some(target) = &resolved_assignee {
            let is_human = is_human_actor(creator);
            if is_human {
                Self::reset_auto_hop_locked(&self.arbiter_home, workspace_id, ws);
            }
            let rev_line = resolved_reviewer
                .as_ref()
                .map(|r| format!("\n完成后将自动移交 @{r} 进行审查；"))
                .unwrap_or_default();
            let goal_line = if goal_text.trim().is_empty() {
                String::new()
            } else {
                format!("\n协同总目标: {}", goal_text.trim())
            };
            let msg = format!(
                "[协同任务单 #{id}] {title}{goal_line}{rev_line}\n> **规则优先级声明**：用户全局规则与仓库规则优先级高于 Arbiter 内置流程模板；未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试。\n请完成实现及编译与静态校验，并在完成后执行:\n`arbiter-ctl task update {id} review \"一句话改动与校验摘要\"`",
                id = task.id,
                title = task.title,
            );
            let _ = Self::deliver_or_enqueue_locked(&self.arbiter_home,
                workspace_id,
                ws,
                target,
                creator,
                msg,
                "task_assign",
                !is_human,
            );
        }

        drop(map);
        self.notify_ui();
        Ok(task)
    }

    /// 更新协同任务状态并自动触发 Review 交接 / 打回修改 / 主控汇报闭环
    pub fn update_board_task(
        &self,
        workspace_id: Uuid,
        actor: &str,
        id: u32,
        mut status: SwarmTaskStatus,
        note: Option<String>,
    ) -> Result<SwarmTask> {
        let actor_clean = actor.trim().trim_start_matches('@').to_string();
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map
            .get_mut(&workspace_id)
            .with_context(|| format!("未找到工作区 {workspace_id}"))?;
        self.ensure_board_loaded(workspace_id, ws);

        let fallback_reviewer = ws
            .terminals
            .iter()
            .find(|t| t.is_alive() && t.role == "reviewer" && t.agent_name != actor_clean)
            .map(|t| t.agent_name.clone());
        let lead_agent = ws
            .terminals
            .iter()
            .find(|t| t.is_alive() && t.role == "lead" && t.agent_name != actor_clean)
            .map(|t| t.agent_name.clone());

        let (updated_task, handoff_target, handoff_kind, handoff_msg) = {
            let board = ws.board.get_or_insert_with(WorkspaceBoard::default);
            let auto_review = board.auto_review_handoff;
            let Some(task) = board.tasks.iter_mut().find(|t| t.id == id) else {
                bail!("未找到任务 #{id}");
            };

            let note_str = note.map(|s| s.trim().to_string()).unwrap_or_default();
            if !note_str.is_empty() {
                task.note = note_str.clone();
            }

            let effective_reviewer = task.reviewer.clone().or(fallback_reviewer);
            // 若开启自动流转且执行者不是审查员，编码员误标 Done 也自动进入 Review 队列先由审查员把关
            if status == SwarmTaskStatus::Done
                && auto_review
                && let Some(rev) = &effective_reviewer
                && !is_human_actor(&actor_clean)
                && rev != &actor_clean
            {
                status = SwarmTaskStatus::Review;
            }
            task.status = status;
            task.updated_at = now_unix();

            let mut target: Option<String> = None;
            let mut kind = "handoff";
            let mut msg = String::new();

            if status == SwarmTaskStatus::Review
                && let Some(rev) = effective_reviewer
                && rev != actor_clean
            {
                kind = "review_handoff";
                target = Some(rev);
                msg = format!(
                    "[协同自动流转 · 请审查任务 #{id}] {}\n来自 @{actor_clean} 提交说明: {}\n请检查代码改动与 git diff：\n- 通过执行: `arbiter-ctl task update {id} done \"审查通过说明\"`\n- 发现问题需打回执行: `arbiter-ctl task update {id} doing \"具体修改要求\"`{CODE_REVIEW_SCOPE_GUARD}",
                    task.title,
                    if task.note.is_empty() {
                        "已完成实现"
                    } else {
                        &task.note
                    }
                );
            } else if status == SwarmTaskStatus::Doing
                && let Some(assignee) = task.assignee.clone()
                && assignee != actor_clean
            {
                kind = "rework_handoff";
                target = Some(assignee);
                msg = format!(
                    "[协同自动流转 · 任务 #{id} 打回修改] {}\n> **规则优先级声明**：用户全局规则与仓库规则优先级高于 Arbiter 内置流程模板；未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试。\n反馈来自 @{actor_clean}: {}\n请修正并完成编译与静态校验后重新执行: `arbiter-ctl task update {id} review \"修复说明\"`",
                    task.title,
                    if task.note.is_empty() {
                        "请重新检查改动"
                    } else {
                        &task.note
                    }
                );
            } else if status == SwarmTaskStatus::Done
                && let Some(lead) = lead_agent
            {
                kind = "done_report";
                target = Some(lead);
                msg = format!(
                    "[协同完成汇报 · 任务 #{id}] {} 已完成验收（由 @{actor_clean} 确认）：{}",
                    task.title,
                    if task.note.is_empty() {
                        "通过"
                    } else {
                        &task.note
                    }
                );
            }

            let cloned = task.clone();
            let snapshot = board.clone();
            self.save_board_disk(workspace_id, &snapshot);
            (cloned, target, kind, msg)
        };

        if let Some(t) = handoff_target {
            let is_human = is_human_actor(&actor_clean);
            if is_human {
                Self::reset_auto_hop_locked(&self.arbiter_home, workspace_id, ws);
            }
            let _ = Self::deliver_or_enqueue_locked(&self.arbiter_home,
                workspace_id,
                ws,
                &t,
                &actor_clean,
                handoff_msg,
                handoff_kind,
                !is_human,
            );
        }

        drop(map);
        self.notify_ui();
        Ok(updated_task)
    }

    pub fn delete_board_task(&self, workspace_id: Uuid, id: u32) {
        if let Ok(mut map) = self.workspaces.lock()
            && let Some(ws) = map.get_mut(&workspace_id)
        {
            self.ensure_board_loaded(workspace_id, ws);
            if let Some(board) = ws.board.as_mut() {
                board.tasks.retain(|t| t.id != id);
                let snapshot = board.clone();
                self.save_board_disk(workspace_id, &snapshot);
            }
        }
        self.notify_ui();
    }

    /// 动态刷新工作区下在线终端的会话提示词文件（prompt-<agent>.md）与首条消息兜底缓存
    pub fn refresh_workspace_prompt_files(&self, workspace_id: Uuid) {
        let Some((
            project_name,
            workspace_name,
            is_virtual,
            root_dir,
            custom_prompt,
            ws_snap,
            proj_snap,
        )) = (|| {
            let store_guard = self.store.lock().ok()?;
            let store_arc = store_guard.as_ref()?;
            let store = store_arc.lock().ok()?;
            let ws = store.get_workspace(workspace_id)?;
            let proj = store.get_project(ws.project_id)?;
            Some((
                proj.name.clone(),
                ws.name.clone(),
                matches!(ws.kind, WorkspaceKind::Virtual),
                proj.root_path.display().to_string(),
                ws.system_prompt.clone(),
                ws.clone(),
                proj.clone(),
            ))
        })()
        else {
            return;
        };

        let terminals = self.workspace_terminals(workspace_id);
        if terminals.is_empty() {
            return;
        }
        let tmp_dir = self
            .arbiter_home
            .join("workspaces")
            .join(workspace_id.to_string())
            .join("session-configs");

        let flow_cfg = self.workspace_flow_config(workspace_id);
        let spec_root_str = flow_cfg.spec_root.as_ref().map(|p| p.display().to_string());
        let (change_id, spec_hub_path, primary_repo, mounted_repos_summary) =
            extract_ws_prompt_extras(&ws_snap, &proj_snap, &flow_cfg);
        for term in terminals {
            if !term.is_alive() || term.provider_id == "shell" {
                continue;
            }
            let role = AgentRole::from_str_lossy(&term.role);
            let phase_tag = term.phase_tag();
            let ctx = WorkspacePromptContext {
                workspace_id: Some(workspace_id.to_string()),
                project_name: project_name.clone(),
                workspace_name: workspace_name.clone(),
                is_virtual,
                cwd: term.cwd.display().to_string(),
                root_dir: root_dir.clone(),
                role_label: role.label().to_string(),
                role_duty: role.duty_prompt().to_string(),
                custom_prompt: custom_prompt.clone(),
                spec_root: spec_root_str.clone(),
                spec_change: flow_cfg.active_change.clone(),
                spec_role: describe_terminal_spec_role(
                    phase_tag.as_deref(),
                    &flow_cfg.role_bindings,
                    &term.agent_name,
                ),
                change_id: change_id.clone(),
                spec_hub_path: spec_hub_path.clone(),
                primary_repo: primary_repo.clone(),
                mounted_repos_summary: mounted_repos_summary.clone(),
                commit_template: proj_snap.commit_template.clone(),
            };
            let mut collab_prompt = build_collab_prompt(&term.agent_name, &ctx);
            let mut first_hint = build_first_message_hint(&term.agent_name, role, &ctx);
            let library_context = arbiter_plugin::provider::build_library_session_context(&term.provider_id, &ctx);
            if !library_context.is_empty() {
                collab_prompt.push_str("\n\n");
                collab_prompt.push_str(&library_context);
                first_hint.push_str("\n\n");
                first_hint.push_str(&library_context);
            }
            let _ = fs::create_dir_all(&tmp_dir);
            let prompt_file = tmp_dir.join(format!("prompt-{}.md", term.agent_name));
            let _ = fs::write(prompt_file, &collab_prompt);
            term.set_first_message_hint(first_hint);
        }
    }

    /// 一键向工作区全部在线终端同步最新队友名册、总目标、任务看板与协同命令约定
    pub fn broadcast_human_protocol_sync(&self, workspace_id: Uuid) -> Result<usize> {
        let ws_meta = (|| {
            let store_guard = self.store.lock().ok()?;
            let store_arc = store_guard.as_ref()?;
            let store = store_arc.lock().ok()?;
            let ws = store.get_workspace(workspace_id)?;
            let proj = store.get_project(ws.project_id)?;
            Some((
                proj.name.clone(),
                ws.name.clone(),
                matches!(ws.kind, WorkspaceKind::Virtual),
                ws.effective_dir(proj).display().to_string(),
                proj.root_path.display().to_string(),
                ws.system_prompt.clone(),
                ws.clone(),
                proj.clone(),
            ))
        })();

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map
            .get_mut(&workspace_id)
            .with_context(|| format!("工作区 {workspace_id} 尚无活跃终端"))?;
        self.ensure_board_loaded(workspace_id, ws);
        Self::reset_auto_hop_locked(&self.arbiter_home, workspace_id, ws);

        let alive_peers: Vec<(String, String, String, String, Option<String>)> = ws
            .terminals
            .iter()
            .filter(|t| t.is_alive())
            .map(|t| {
                let role_label = AgentRole::from_str_lossy(&t.role).label().to_string();
                (
                    t.agent_name.clone(),
                    t.role.clone(),
                    role_label,
                    t.cwd.display().to_string(),
                    t.phase_tag(),
                )
            })
            .collect();
        if alive_peers.is_empty() {
            bail!("当前工作区暂无在线终端");
        }

        let roster_lines: Vec<String> = alive_peers
            .iter()
            .map(|(n, r, rl, _, _)| format!("- @{n} ({rl}/{r})"))
            .collect();
        let board = ws.board.clone().unwrap_or_default();
        let goal_line = if board.goal.trim().is_empty() {
            "(尚未设定总目标)".to_string()
        } else {
            board.goal.clone()
        };
        let open_tasks: Vec<String> = board
            .tasks
            .iter()
            .filter(|t| t.status != SwarmTaskStatus::Done)
            .take(8)
            .map(|t| {
                format!(
                    "- #{} [{}] {} (指派:{})",
                    t.id,
                    t.status.label(),
                    t.title,
                    t.assignee.as_deref().unwrap_or("-")
                )
            })
            .collect();

        let mut sent = 0usize;
        for (name, role_id, role_label, term_cwd, phase_tag) in &alive_peers {
            let role_duty = AgentRole::from_str_lossy(role_id).duty_prompt();
            let tasks_sec = if open_tasks.is_empty() {
                "(暂无未完成任务)".to_string()
            } else {
                open_tasks.join("\n")
            };
            let mut payload = format!(
                "[Arbiter 团队协同同步 · 你的角色: @{name} ({role_label})]\n\
                 {role_duty}\n\
                 协同总目标: {goal_line}\n\
                 当前在线队友:\n{}\n\
                 当前待办看板:\n{tasks_sec}\n\
                 请严格使用 `arbiter-ctl spec status|add|claim|submit|approve|reject|amend|reopen|sync-design`、`arbiter-ctl send @队友 \"内容\"` 与队友联动，禁止直接假装替其他角色完成工作。",
                roster_lines.join("\n")
            );
            if let Some((
                proj_name,
                ws_name,
                is_virtual,
                _,
                root_dir,
                custom_prompt,
                ws_snap,
                proj_snap,
            )) = &ws_meta
            {
                let flow_cfg =
                    Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
                let (change_id, spec_hub_path, primary_repo, mounted_repos_summary) =
                    extract_ws_prompt_extras(ws_snap, proj_snap, &flow_cfg);
                let ctx = WorkspacePromptContext {
                    workspace_id: Some(workspace_id.to_string()),
                    project_name: proj_name.clone(),
                    workspace_name: ws_name.clone(),
                    is_virtual: *is_virtual,
                    cwd: term_cwd.clone(),
                    root_dir: root_dir.clone(),
                    role_label: role_label.clone(),
                    role_duty: role_duty.to_string(),
                    custom_prompt: custom_prompt.clone(),
                    spec_root: flow_cfg.spec_root.as_ref().map(|p| p.display().to_string()),
                    spec_change: flow_cfg.active_change.clone(),
                    spec_role: describe_terminal_spec_role(
                        phase_tag.as_deref(),
                        &flow_cfg.role_bindings,
                        name,
                    ),
                    change_id,
                    spec_hub_path,
                    primary_repo,
                    mounted_repos_summary,
                    commit_template: proj_snap.commit_template.clone(),
                };
                if let Some(rendered) = render_workspace_custom_prompt(custom_prompt, name, &ctx) {
                    payload.push_str("\n\n[工作区固定提示词]\n");
                    payload.push_str(&rendered);
                }
            }
            if Self::deliver_or_enqueue_locked(&self.arbiter_home,
                    workspace_id,
                    ws,
                    name,
                    "user",
                    payload,
                    "protocol_sync",
                    false,
                )
                .is_ok()
            {
                sent += 1;
            }
        }
        drop(map);
        self.notify_ui();
        Ok(sent)
    }

    /// 人类从 UI @派单栏或源码/Diff 批注发送给指定终端（不计入自动跳数并重置熔断）
    pub fn dispatch_human_message(
        &self,
        workspace_id: Uuid,
        target: &str,
        message: String,
    ) -> Result<()> {
        self.dispatch_human_message_with_pre_compact(workspace_id, target, message, None)
    }

    /// 人类派发消息入口（支持复用空闲终端前按阶段槽位触发预紧缩）
    pub fn dispatch_human_message_with_pre_compact(
        &self,
        workspace_id: Uuid,
        target_agent: &str,
        content: String,
        pre_compact_slot: Option<StageSlot>,
    ) -> Result<()> {
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map
            .get_mut(&workspace_id)
            .with_context(|| format!("工作区 {workspace_id} 尚无活跃终端"))?;
        Self::reset_auto_hop_locked(&self.arbiter_home, workspace_id, ws);

        self.deliver_or_enqueue_with_meta_locked(
            workspace_id,
            ws,
            target_agent,
            "user",
            content,
            "human_dispatch",
            false,
            None,
            pre_compact_slot,
        )?;
        drop(map);
        self.notify_ui();
        Ok(())
    }

    /// 处理来自 arbiter-ctl 的本地 IPC 请求
    pub fn handle_ipc(&self, env: IpcRequestEnvelope) -> IpcResponse {
        if let Some(ref client_flavor) = env.client_flavor {
            let current_flavor =
                arbiter_workspace::app_flavor_id(arbiter_workspace::current_app_flavor());
            if client_flavor != current_flavor {
                return IpcResponse::err_code(
                    crate::protocol::IPC_ERR_FLAVOR_MISMATCH,
                    format!("IPC 风味冲突: 客户端为 {client_flavor}，当前服务端为 {current_flavor}"),
                );
            }
        }

        if env.auth_token != self.ipc_token && !env.auth_token.is_empty() {
            return IpcResponse::err_code(
                crate::protocol::IPC_ERR_AUTH_INVALID,
                "IPC 鉴权令牌无效",
            );
        }

        if !matches!(env.request,
            IpcRequest::NotifyState { .. }
                | IpcRequest::SpecApprove { .. }
                | IpcRequest::SpecReject { .. }
                | IpcRequest::TaskUpdate { status: SwarmTaskStatus::Done | SwarmTaskStatus::Doing, .. }
        ) {
            let sender_clean = env.from_agent.trim().trim_start_matches('@');
            if !sender_clean.is_empty()
                && let Ok(map) = self.workspaces.lock()
                && let Some(ws) = map.get(&env.workspace_id)
                && let Some(term) = ws.terminals.iter().find(|t| t.agent_name == sender_clean)
            {
                term.touch_ipc_activity();
            }
        }

        match env.request {
            IpcRequest::Peers => {
                let peers = self.list_peers(env.workspace_id);
                let data = serde_json::to_value(&peers).unwrap_or(serde_json::Value::Null);
                IpcResponse::ok_data(format!("共 {} 个终端成员", peers.len()), data)
            }
            IpcRequest::Board => {
                let cfg = self.workspace_flow_config(env.workspace_id);
                let tasks = self.sync_and_get_flow_tasks(env.workspace_id, None);
                let peers = self.list_peers(env.workspace_id);
                let legacy_tasks: Vec<SwarmTask> = tasks
                    .iter()
                    .enumerate()
                    .map(|(idx, t)| SwarmTask {
                        id: t.key.parse::<u32>().unwrap_or((idx + 1) as u32),
                        title: t.title.clone(),
                        assignee: t.assignee.clone(),
                        reviewer: t.reviewer.clone(),
                        creator: "specflow".to_string(),
                        status: t.status,
                        note: t.note.clone(),
                        updated_at: t.updated_at,
                    })
                    .collect();
                let goal = cfg
                    .active_change
                    .as_deref()
                    .map(|c| format!("Spec: {c}"))
                    .unwrap_or_else(|| "临时任务".to_string());
                let data = serde_json::json!({
                    "goal": goal,
                    "mode": cfg.mode,
                    "active_change": cfg.active_change,
                    "peers": peers,
                    "tasks": legacy_tasks,
                    "flow_tasks": tasks,
                });
                IpcResponse::ok_data(format!("{goal} | 任务数: {}", tasks.len()), data)
            }
            IpcRequest::SetGoal { goal } => {
                self.set_workspace_goal(env.workspace_id, goal.clone());
                IpcResponse::ok_msg(format!("已更新工作区协同目标: {goal}"))
            }
            IpcRequest::TaskAdd {
                title,
                assignee,
                reviewer,
                bug_id,
            } => {
                let creator = if env.from_agent.trim().is_empty() {
                    "agent".to_string()
                } else {
                    env.from_agent.clone()
                };
                match self.flow_add_task_with_bug(
                    env.workspace_id,
                    None,
                    title,
                    assignee.clone(),
                    reviewer,
                    Vec::new(),
                    &creator,
                    bug_id,
                ) {
                    Ok(t) => {
                        let has_implementer = assignee.is_some()
                            || self
                                .resolve_stage_agent_in_workspace(
                                    env.workspace_id,
                                    StageSlot::Implement,
                                    None,
                                )
                                .is_some();
                        let dispatched = if has_implementer {
                            self.flow_dispatch_task(env.workspace_id, &t.key, &creator, assignee)
                                .unwrap_or(t)
                        } else {
                            t
                        };
                        IpcResponse::ok_data(
                            format!(
                                "已创建任务 #{} -> {}",
                                dispatched.key,
                                dispatched.assignee.as_deref().unwrap_or("待分配")
                            ),
                            serde_json::to_value(&dispatched).unwrap_or(serde_json::Value::Null),
                        )
                    }
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
            IpcRequest::TaskUpdate {
                id,
                status,
                note,
                review_dispatch_id,
            } => {
                let actor = if env.from_agent.trim().is_empty() {
                    "agent".to_string()
                } else {
                    env.from_agent.clone()
                };
                let key = id.to_string();
                if matches!(status, SwarmTaskStatus::Done | SwarmTaskStatus::Doing)
                    && let Some(t) = self
                        .flow_get_overlay(env.workspace_id)
                        .tasks
                        .iter()
                        .find(|t| t.key == key)
                    && t.status == SwarmTaskStatus::Review
                    && let Err(msg) = self.authorize_approval(
                        env.workspace_id,
                        &key,
                        ApprovalCaller::IpcTerminal {
                            agent_name: &env.from_agent,
                            caller_token: &env.caller_token,
                        },
                    )
                {
                    return IpcResponse::err(msg);
                }
                let res: Result<(FlowTask, Option<ReviewDeliveryOutcome>)> = match status {
                    SwarmTaskStatus::Review => self
                        .flow_submit_task_with_outcome(env.workspace_id, &key, &actor, note)
                        .map(|(t, o)| (t, Some(o))),
                    SwarmTaskStatus::Done => self
                        .flow_approve_task_from_ipc(
                            env.workspace_id,
                            &key,
                            &actor,
                            note,
                            review_dispatch_id.as_deref(),
                        )
                        .map(|(t, _)| (t, None)),
                    SwarmTaskStatus::Doing => self
                        .flow_reject_task_with_findings_from_ipc(
                            env.workspace_id,
                            &key,
                            &actor,
                            note.unwrap_or_else(|| "请重新检查并修正改动".to_string()),
                            Vec::new(),
                            review_dispatch_id.as_deref(),
                        )
                        .map(|t| (t, None)),
                    SwarmTaskStatus::Todo => self
                        .flow_claim_task(env.workspace_id, &key, &actor)
                        .map(|t| (t, None)),
                };
                match res {
                    Ok((t, outcome_opt)) => {
                        let summary = match outcome_opt {
                            Some(ReviewDeliveryOutcome::Delivered) => {
                                if let Some(rev) = t.reviewer.as_deref() {
                                    format!(
                                        "任务 #{} 已更新为 {}，已投递给 @{rev}",
                                        t.key,
                                        t.status.label()
                                    )
                                } else {
                                    format!("任务 #{} 已更新为 {}", t.key, t.status.label())
                                }
                            }
                            Some(ReviewDeliveryOutcome::QueuedBackgroundSpawn) => format!(
                                "任务 #{} 已更新为 {}：等待审查（未自动投递，后台拉起独立审查会话中）",
                                t.key,
                                t.status.label()
                            ),
                            Some(ReviewDeliveryOutcome::NotAutoDelivered) => {
                                if t.status == SwarmTaskStatus::Review
                                    && !is_manual_acceptance_task(&t)
                                {
                                    format!(
                                        "任务 #{} 已更新为 {}：等待审查（未自动投递）",
                                        t.key,
                                        t.status.label()
                                    )
                                } else {
                                    format!("任务 #{} 已更新为 {}", t.key, t.status.label())
                                }
                            }
                            None => format!("任务 #{} 已更新为 {}", t.key, t.status.label()),
                        };
                        IpcResponse::ok_data(
                            summary,
                            serde_json::to_value(&t).unwrap_or(serde_json::Value::Null),
                        )
                    }
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
            IpcRequest::Send { target, message } => {
                let clean = target.trim().trim_start_matches('@').to_string();
                let Ok(mut map) = self.workspaces.lock() else {
                    return IpcResponse::err("协同引擎锁冲突");
                };
                let Some(ws) = map.get_mut(&env.workspace_id) else {
                    return IpcResponse::err("目标工作区无在线终端");
                };
                let Some(term) = ws
                    .terminals
                    .iter()
                    .find(|t| t.agent_name == clean && t.is_alive())
                    .cloned()
                else {
                    return IpcResponse::err(format!("工作区内未找到在线终端 @{clean}"));
                };

                let target_desc = format_terminal_identity(&term);
                let circuit_broken = ws.circuit_broken || ws.auto_hop_count >= MAX_AUTO_HOPS;
                if circuit_broken {
                    Self::trigger_circuit_break_locked(
                        &self.arbiter_home,
                        &self.pending_code_reviews,
                        env.workspace_id,
                        ws,
                        "连续自动唤醒达到上限，触发工作区熔断",
                    );
                }
                if let Err(error) = Self::deliver_or_enqueue_locked(
                    &self.arbiter_home,
                    env.workspace_id,
                    ws,
                    &clean,
                    &env.from_agent,
                    message,
                    "delivered",
                    true,
                ) {
                    return IpcResponse::err(format!("{error:#}"));
                }
                drop(map);
                self.notify_ui();
                if circuit_broken {
                    IpcResponse::ok_msg(format!(
                        "已触发连续自动唤醒熔断（>{MAX_AUTO_HOPS} 跳），发往 {target_desc} 的消息已暂存队列等待人类确认"
                    ))
                } else {
                    IpcResponse::ok_msg(format!("发往 {target_desc} 的消息已入队"))
                }
            }
            IpcRequest::Broadcast { message } => {
                let peers = self.list_peers(env.workspace_id);
                let mut sent = 0;
                for p in peers {
                    if p.agent_name == env.from_agent || p.state == AgentState::Exited {
                        continue;
                    }
                    let resp = self.handle_ipc(IpcRequestEnvelope {
                        workspace_id: env.workspace_id,
                        from_agent: env.from_agent.clone(),
                        auth_token: env.auth_token.clone(),
                        caller_token: env.caller_token.clone(),
                        client_flavor: None,
                        request: IpcRequest::Send {
                            target: p.agent_name,
                            message: message.clone(),
                        },
                    });
                    if resp.ok {
                        sent += 1;
                    }
                }
                IpcResponse::ok_msg(format!("已广播至 {sent} 个协同终端"))
            }
            IpcRequest::NotifyState { state, silent } => {
                if let Ok(mut map) = self.workspaces.lock()
                    && let Some(ws) = map.get_mut(&env.workspace_id)
                {
                    // 静音 SessionStart 仅记就绪时刻，由巡检防抖结算；非静音 Idle 走原子审批门控
                    let mut stop_applied = state == AgentState::Idle;
                    if let Some(term) = ws.terminals.iter().find(|t| t.agent_name == env.from_agent)
                    {
                        if silent && state == AgentState::Idle {
                            term.mark_session_start_ready();
                            stop_applied = false;
                        } else if state == AgentState::Idle {
                            stop_applied = term.apply_stop_idle_hook();
                        } else {
                            term.set_explicit_state(state);
                        }
                    } else if silent {
                        stop_applied = false;
                    }
                    if stop_applied {
                        Self::mark_stop_hook_hint_locked(
                            &self.arbiter_home,
                            env.workspace_id,
                            ws,
                            &env.from_agent,
                        );
                    } else if state == AgentState::Busy {
                        Self::clear_stop_hook_hint_for_agent_locked(
                            &self.arbiter_home,
                            env.workspace_id,
                            ws,
                            &env.from_agent,
                        );
                    }
                }
                self.notify_ui();
                IpcResponse::ok_msg("状态已同步")
            }
            IpcRequest::RepoList => self.handle_repo_list(env.workspace_id),
            IpcRequest::RepoAdd { repos, base } => {
                self.handle_repo_add(env.workspace_id, &repos, base.as_deref())
            }
            IpcRequest::RepoRemove { repo, force } => {
                self.handle_repo_remove(env.workspace_id, &repo, force)
            }
            IpcRequest::RepoSuggest {
                repo,
                kind,
                reason,
                paused_planning,
            } => self.handle_repo_suggest(
                env.workspace_id,
                &env.from_agent,
                &repo,
                kind,
                &reason,
                paused_planning,
            ),
            IpcRequest::RepoSuggestList => self.handle_repo_suggest_list(env.workspace_id),
            IpcRequest::SpecStatus => {
                let cfg = self.workspace_flow_config(env.workspace_id);
                let seq_before_read = self.workspace_spec_seq(env.workspace_id);
                let md_tasks = self.parse_all_workspace_tasks(env.workspace_id, &cfg);
                let (tasks, _) = self.sync_and_get_flow_tasks_if_ws_seq(
                    env.workspace_id,
                    md_tasks.as_deref(),
                    seq_before_read,
                );
                let overlay = self.flow_get_overlay(env.workspace_id);
                let peers = self.list_peers(env.workspace_id);
                let done_cnt = tasks
                    .iter()
                    .filter(|t| t.status == SwarmTaskStatus::Done)
                    .count();
                let review_cnt = tasks
                    .iter()
                    .filter(|t| t.status == SwarmTaskStatus::Review)
                    .count();
                let effective_routes = self.effective_stage_agent_routes(env.workspace_id);
                let data = serde_json::json!({
                    "mode": cfg.mode,
                    "advance_mode": cfg.advance_mode,
                    "spec_root": cfg.spec_root,
                    "active_change": cfg.active_change,
                    "role_bindings": cfg.role_bindings,
                    "stage_agent_routes": effective_routes,
                    "revision": cfg.revision,
                    "amendments": cfg.amendments,
                    "change_id": cfg.change_id,
                    "design_revision": overlay.design_revision,
                    "tasks_synced_design_rev": overlay.tasks_synced_design_rev,
                    "done": done_cnt,
                    "review": review_cnt,
                    "total": tasks.len(),
                    "peers": peers,
                    "tasks": tasks,
                });
                let label = cfg.active_change.as_deref().unwrap_or("临时任务 (Scratch)");
                IpcResponse::ok_data(
                    format!(
                        "{label} · {done_cnt}/{} 完成 (待审 {review_cnt})",
                        tasks.len()
                    ),
                    data,
                )
            }
            IpcRequest::SpecAdd {
                group,
                title,
                assignee,
                reviewer,
                depends_on,
                bug_id,
            } => {
                let actor = if env.from_agent.trim().is_empty() {
                    "agent".to_string()
                } else {
                    env.from_agent.clone()
                };
                match self.flow_add_task_with_bug(
                    env.workspace_id,
                    group.as_deref(),
                    title,
                    assignee,
                    reviewer,
                    depends_on,
                    &actor,
                    bug_id,
                ) {
                    Ok(t) => IpcResponse::ok_data(
                        format!("已新增任务 #{} [{}]", t.key, t.title),
                        serde_json::to_value(&t).unwrap_or(serde_json::Value::Null),
                    ),
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
            IpcRequest::SpecClaim { key } => {
                let agent = if env.from_agent.trim().is_empty() {
                    "agent".to_string()
                } else {
                    env.from_agent.clone()
                };
                self.refresh_flow_from_tasks_file(env.workspace_id);
                match self.flow_claim_task(env.workspace_id, &key, &agent) {
                    Ok(t) => IpcResponse::ok_data(
                        format!("@{agent} 已认领任务 #{}", t.key),
                        serde_json::to_value(&t).unwrap_or(serde_json::Value::Null),
                    ),
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
            IpcRequest::SpecSubmit {
                key,
                note,
                files,
                commits,
            } => {
                let actor = if env.from_agent.trim().is_empty() {
                    "agent".to_string()
                } else {
                    env.from_agent.clone()
                };
                self.refresh_flow_from_tasks_file(env.workspace_id);
                match self.flow_submit_task_with_scope(
                    env.workspace_id,
                    &key,
                    &actor,
                    note,
                    files,
                    commits,
                ) {
                    Ok((t, outcome)) => {
                        let summary = match outcome {
                            ReviewDeliveryOutcome::Delivered => {
                                if let Some(rev) = t.reviewer.as_deref() {
                                    format!(
                                        "任务 #{} 已提交 ({})，已投递给 @{rev}",
                                        t.key,
                                        t.status.label()
                                    )
                                } else {
                                    format!("任务 #{} 已提交 ({})", t.key, t.status.label())
                                }
                            }
                            ReviewDeliveryOutcome::QueuedBackgroundSpawn => format!(
                                "任务 #{} 已提交 ({})：等待审查（未自动投递，后台拉起独立审查会话中）",
                                t.key,
                                t.status.label()
                            ),
                            ReviewDeliveryOutcome::NotAutoDelivered => {
                                if t.status == SwarmTaskStatus::Review
                                    && !is_manual_acceptance_task(&t)
                                {
                                    format!(
                                        "任务 #{} 已提交 ({})：等待审查（未自动投递）",
                                        t.key,
                                        t.status.label()
                                    )
                                } else {
                                    format!("任务 #{} 已提交 ({})", t.key, t.status.label())
                                }
                            }
                        };
                        IpcResponse::ok_data(
                            summary,
                            serde_json::to_value(&t).unwrap_or(serde_json::Value::Null),
                        )
                    }
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
            IpcRequest::SpecApprove {
                key,
                note,
                review_dispatch_id,
            } => {
                let actor = if env.from_agent.trim().is_empty() {
                    "agent".to_string()
                } else {
                    env.from_agent.clone()
                };
                if let Err(msg) = self.authorize_approval(
                    env.workspace_id,
                    &key,
                    ApprovalCaller::IpcTerminal {
                        agent_name: &env.from_agent,
                        caller_token: &env.caller_token,
                    },
                ) {
                    return IpcResponse::err(msg);
                }
                self.refresh_flow_from_tasks_file(env.workspace_id);
                match self.flow_approve_task_from_ipc(
                    env.workspace_id,
                    &key,
                    &actor,
                    note,
                    review_dispatch_id.as_deref(),
                ) {
                    Ok((t, next_opt)) => {
                        let next_hint = next_opt
                            .as_deref()
                            .map(|n| format!("，已自动续派 #{n}"))
                            .unwrap_or_default();
                        IpcResponse::ok_data(
                            format!("任务 #{} 已审查通过{next_hint}", t.key),
                            serde_json::to_value(&t).unwrap_or(serde_json::Value::Null),
                        )
                    }
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
            IpcRequest::SpecReject {
                key,
                note,
                findings,
                review_dispatch_id,
            } => {
                let actor = if env.from_agent.trim().is_empty() {
                    "agent".to_string()
                } else {
                    env.from_agent.clone()
                };
                if let Err(msg) = self.authorize_approval(
                    env.workspace_id,
                    &key,
                    ApprovalCaller::IpcTerminal {
                        agent_name: &env.from_agent,
                        caller_token: &env.caller_token,
                    },
                ) {
                    return IpcResponse::err(msg);
                }
                self.refresh_flow_from_tasks_file(env.workspace_id);
                match self.flow_reject_task_with_findings_from_ipc(
                    env.workspace_id,
                    &key,
                    &actor,
                    note,
                    findings,
                    review_dispatch_id.as_deref(),
                ) {
                    Ok(t) => IpcResponse::ok_data(
                        if t.escalated {
                            format!("任务 #{} 第 {} 轮打回已触发人工裁决", t.key, t.review_rounds)
                        } else {
                            format!("任务 #{} 已打回修改 (第 {} 轮)", t.key, t.review_rounds)
                        },
                        serde_json::to_value(&t).unwrap_or(serde_json::Value::Null),
                    ),
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
            IpcRequest::SpecAmend { reason } => {
                let actor = if env.from_agent.trim().is_empty() {
                    "agent".to_string()
                } else {
                    env.from_agent.clone()
                };
                match self.flow_amend_requirement(env.workspace_id, reason, &actor) {
                    Ok(rev) => IpcResponse::ok_data(
                        format!("已发起需求变更 (Rev {rev})"),
                        serde_json::json!({ "revision": rev }),
                    ),
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
            IpcRequest::SpecReopen { key, reason } => {
                let actor = if env.from_agent.trim().is_empty() {
                    "agent".to_string()
                } else {
                    env.from_agent.clone()
                };
                self.refresh_flow_from_tasks_file(env.workspace_id);
                match self.flow_reopen_task(env.workspace_id, &key, &actor, reason) {
                    Ok(t) => IpcResponse::ok_data(
                        format!("任务 #{} 已重开回待办", t.key),
                        serde_json::to_value(&t).unwrap_or(serde_json::Value::Null),
                    ),
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
            IpcRequest::SpecDecision { content } => {
                let actor = if env.from_agent.trim().is_empty() {
                    "agent".to_string()
                } else {
                    env.from_agent.clone()
                };
                match self.flow_add_decision(env.workspace_id, content, &actor) {
                    Ok(cnt) => IpcResponse::ok_msg(format!("已记录共享决策并同步在线队友 (共 {cnt} 条)")),
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
            IpcRequest::SpecHandoff { key, target, note } => {
                let actor = if env.from_agent.trim().is_empty() {
                    "agent".to_string()
                } else {
                    env.from_agent.clone()
                };
                match self.flow_hot_swap_task(env.workspace_id, &key, &target, &actor, note) {
                    Ok(t) => IpcResponse::ok_data(
                        format!("已将任务 #{} 热转交给 {}", t.key, t.assignee.as_deref().unwrap_or("")),
                        serde_json::to_value(&t).unwrap_or(serde_json::Value::Null),
                    ),
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
            IpcRequest::SpecCheckList => {
                let checks = self.flow_checks(env.workspace_id);
                IpcResponse::ok_data(
                    format!("当前验证清单共 {} 项", checks.len()),
                    serde_json::to_value(&checks).unwrap_or(serde_json::Value::Null),
                )
            }
            IpcRequest::SpecCheckAdd {
                name,
                kind,
                repo,
                command,
            } => {
                let parsed_kind = match kind.trim().to_ascii_lowercase().as_str() {
                    "gate" | "wait_gate" | "wait" => FlowCheckKind::WaitGate,
                    "manual" => FlowCheckKind::Manual,
                    _ => FlowCheckKind::Command,
                };
                match self.flow_add_check(env.workspace_id, name, parsed_kind, repo, command, true) {
                    Ok(item) => IpcResponse::ok_data(
                        format!("已添加验证项 [{}] {}", item.id, item.name),
                        serde_json::to_value(&item).unwrap_or(serde_json::Value::Null),
                    ),
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
            IpcRequest::SpecCheckPass { id, passed, output } => {
                let st = if passed {
                    FlowCheckStatus::Passed
                } else {
                    FlowCheckStatus::Failed
                };
                match self.flow_set_check_result(
                    env.workspace_id,
                    &id,
                    st,
                    Some(if passed { 0 } else { 1 }),
                    output.unwrap_or_default(),
                ) {
                    Ok(item) => IpcResponse::ok_data(
                        format!("验证项 [{}] 已更新为 {}", item.id, item.status.label()),
                        serde_json::to_value(&item).unwrap_or(serde_json::Value::Null),
                    ),
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
            IpcRequest::SpecValidate => {
                let cfg = self.workspace_flow_config(env.workspace_id);
                let Some((root, chg)) = cfg.spec_root.clone().zip(cfg.active_change.clone()) else {
                    return IpcResponse::err("当前工作区未绑定 OpenSpec 变更");
                };
                if cfg.mode == FlowMode::Scratch {
                    return IpcResponse::err("临时任务模式无需执行 OpenSpec 校验");
                }
                let (biz_repos, chg_id) = self.workspace_business_repos(env.workspace_id, &cfg);
                let (ws_spec_opt, proj_spec_hub_opt) = (|| {
                    let store_guard = self.store.lock().ok()?;
                    let store_arc = store_guard.as_ref().cloned()?;
                    drop(store_guard);
                    let store = store_arc.lock().ok()?;
                    let ws = store.get_workspace(env.workspace_id)?;
                    let proj = store.get_project(ws.project_id);
                    Some((
                        ws.worktree_spec().cloned(),
                        proj.and_then(|p| p.spec_hub.as_ref().map(|sh| sh.path.clone())),
                    ))
                })()
                .unwrap_or((None, None));
                let mut targets: Vec<RepoValidateTarget> = Vec::new();
                for (rname, rpath) in &biz_repos {
                    if let Some(sub_dir) = find_subrepo_change_dir(rpath, &chg, chg_id.as_deref())
                        && let Some(sub_name) =
                            sub_dir.file_name().and_then(|s| s.to_str()).map(str::to_string)
                    {
                        targets.push(RepoValidateTarget {
                            repo_name: rname.clone(),
                            repo_path: rpath.clone(),
                            change_dir_name: sub_name,
                            is_spec_hub: false,
                        });
                    }
                }
                let main_dir = root.join("openspec").join("changes").join(&chg);
                let mut extra_dirs: Vec<PathBuf> = Vec::new();
                for t in &targets {
                    let d = t
                        .repo_path
                        .join("openspec")
                        .join("changes")
                        .join(&t.change_dir_name);
                    if !paths_equal(&d, &main_dir)
                        && !extra_dirs.iter().any(|ed| paths_equal(ed, &d))
                    {
                        extra_dirs.push(d);
                    }
                }
                let spec_root_path = root.clone();
                if !targets.iter().any(|t| paths_equal(&t.repo_path, &root)) {
                    let root_is_spec_hub = ws_spec_opt.as_ref().is_some_and(|spec| {
                        spec.mounted_repos.iter().any(|r| {
                            r.is_spec_hub
                                && (paths_equal(&root, &r.worktree_path)
                                    || paths_equal(&root, &r.origin_repo_path))
                        })
                    }) || proj_spec_hub_opt
                        .as_ref()
                        .is_some_and(|sh_path| paths_equal(&root, sh_path))
                        || biz_repos.iter().any(|(_, rpath)| !paths_equal(rpath, &root));
                    let root_name = root
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("SpecHub")
                        .to_string();
                    targets.push(RepoValidateTarget {
                        repo_name: root_name,
                        repo_path: root,
                        change_dir_name: chg.clone(),
                        is_spec_hub: root_is_spec_hub,
                    });
                }
                let ws_report = validate_openspec_workspace_ex(&targets);
                let fingerprint =
                    arbiter_plugin::openspec_docs_fingerprint(&spec_root_path, &chg, &extra_dirs);
                let docs_sha256 =
                    compute_validate_docs_sha256(&spec_root_path, &chg, &extra_dirs);
                let _ = self.set_validate_snapshot(
                    env.workspace_id,
                    ws_report.all_ok,
                    ws_report.merged_report.clone(),
                    fingerprint,
                    docs_sha256,
                    "ctl",
                );
                let data = serde_json::json!({
                    "ok": ws_report.all_ok,
                    "change": chg,
                    "report": ws_report.merged_report,
                    "repo_reports": ws_report.repo_reports,
                });
                if ws_report.all_ok {
                    IpcResponse::ok_data("OpenSpec 校验通过", data)
                } else {
                    IpcResponse {
                        ok: false,
                        message: ws_report.merged_report,
                        data: Some(data),
                        error_code: None,
                    }
                }
            }
            IpcRequest::SpecCritic {
                verdict,
                summary,
                expected_change_key,
                expected_proposal_version,
                expected_design_revision,
                dispatch_id,
            } => {
                let outcome = match verdict.trim().to_ascii_lowercase().as_str() {
                    "pass" => CriticOutcome::Pass,
                    "block" => CriticOutcome::Block,
                    other => {
                        return IpcResponse::err(format!(
                            "挑刺结论必须为 pass 或 block，收到: {other}"
                        ));
                    }
                };
                let reporter = if env.from_agent.trim().is_empty() {
                    "agent".to_string()
                } else {
                    env.from_agent.trim().trim_start_matches('@').to_string()
                };
                if let Err(msg) = self.authorize_critic_reporter(
                    env.workspace_id,
                    &reporter,
                    &env.caller_token,
                ) {
                    return IpcResponse::err(msg);
                }
                match self.flow_critic_verdict_ex(
                    env.workspace_id,
                    outcome,
                    summary,
                    &reporter,
                    expected_change_key.as_deref(),
                    expected_proposal_version,
                    expected_design_revision,
                    dispatch_id,
                ) {
                    Ok(v) => IpcResponse::ok_data(
                        format!("已记录方案挑刺结论 v{}：{:?}", v.version, v.outcome),
                        serde_json::to_value(&v).unwrap_or(serde_json::Value::Null),
                    ),
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
            IpcRequest::SpecBugAdd {
                title,
                severity,
                related_task,
                body,
                attachments,
            } => {
                let severity = match severity.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(s) => match BugSeverity::from_str_lossy(s) {
                        Some(v) => v,
                        None => return IpcResponse::err(format!("严重级别必须为 P0-P3，收到: {s}")),
                    },
                    None => BugSeverity::P2,
                };
                let reporter = if env.from_agent.trim().is_empty() {
                    "agent".to_string()
                } else {
                    env.from_agent.trim().trim_start_matches('@').to_string()
                };
                match self.flow_bug_add(
                    env.workspace_id,
                    title,
                    severity,
                    related_task,
                    body.unwrap_or_default(),
                    attachments,
                    &reporter,
                ) {
                    Ok(b) => IpcResponse::ok_data(
                        format!("已提报 BUG-{} [{}]（待归因）", b.id, b.title),
                        serde_json::to_value(&b).unwrap_or(serde_json::Value::Null),
                    ),
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
            IpcRequest::SpecBugTriage { id, kind, reason } => {
                let Some(kind) = BugKind::from_str_lossy(&kind) else {
                    return IpcResponse::err(format!(
                        "归因类型必须为 impl|design|requirement|invalid，收到: {kind}"
                    ));
                };
                let actor = if env.from_agent.trim().is_empty() {
                    "agent".to_string()
                } else {
                    env.from_agent.clone()
                };
                match self.flow_bug_triage(env.workspace_id, id, kind, reason, &actor, false) {
                    Ok(b) => IpcResponse::ok_data(
                        format!("已记录 BUG-{} 归因建议：{}（待用户确认）", b.id, kind.as_str()),
                        serde_json::to_value(&b).unwrap_or(serde_json::Value::Null),
                    ),
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
            IpcRequest::SpecBugEscalate { id, reason } => {
                let actor = if env.from_agent.trim().is_empty() {
                    "agent".to_string()
                } else {
                    env.from_agent.clone()
                };
                match self.flow_bug_escalate(env.workspace_id, id, reason, &actor) {
                    Ok(b) => IpcResponse::ok_data(
                        format!("BUG-{} 已升级为方案缺陷，回到「② 方案」修订", b.id),
                        serde_json::to_value(&b).unwrap_or(serde_json::Value::Null),
                    ),
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
            IpcRequest::SpecBugList => {
                let (bugs, tasks) = self.flow_bugs(env.workspace_id);
                let items: Vec<serde_json::Value> = bugs
                    .iter()
                    .map(|b| {
                        let mut v = serde_json::to_value(b).unwrap_or(serde_json::Value::Null);
                        v["stage"] = serde_json::json!(bug_stage(b, &tasks));
                        v
                    })
                    .collect();
                IpcResponse::ok_data(
                    format!("共 {} 个 Bug", items.len()),
                    serde_json::json!({ "bugs": items }),
                )
            }
            IpcRequest::SpecBugLinkProposal {
                id,
                external_note,
                sync,
                absorbed_reason,
            } => self.handle_spec_bug_link_proposal(
                env.workspace_id,
                &env.from_agent,
                id,
                external_note.as_deref(),
                sync,
                absorbed_reason.as_deref(),
            ),
            IpcRequest::SpecSyncDesign => {
                let actor = if env.from_agent.trim().is_empty() {
                    "agent".to_string()
                } else {
                    env.from_agent.clone()
                };
                match self.flow_sync_design_from_disk(env.workspace_id, &actor) {
                    Ok(ver) => IpcResponse::ok_data(
                        format!("已同步技术方案与需求基线至 v{ver}"),
                        serde_json::json!({ "synced_version": ver }),
                    ),
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
            IpcRequest::DiscoverySync {
                discovery_id,
                status,
                final_title,
                final_summary,
                suggested_slug,
                result_file,
                promoted_change,
            } => {
                let actor = if env.from_agent.trim().is_empty() {
                    "agent".to_string()
                } else {
                    env.from_agent.clone()
                };
                match self.handle_discovery_sync(
                    env.workspace_id,
                    &actor,
                    discovery_id,
                    status,
                    final_title,
                    final_summary,
                    suggested_slug,
                    result_file,
                    promoted_change,
                ) {
                    Ok(updated) => IpcResponse::ok_data("已同步需求孵化状态至 Arbiter UI", updated),
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
            IpcRequest::SpecPromote {
                slug,
                title,
                summary,
                discovery_id,
                result_file,
                quick,
            } => {
                let actor = if env.from_agent.trim().is_empty() {
                    "agent".to_string()
                } else {
                    env.from_agent.clone()
                };
                match self.handle_spec_promote(
                    env.workspace_id,
                    &actor,
                    &slug,
                    title,
                    summary,
                    discovery_id,
                    result_file,
                    quick,
                ) {
                    Ok(data) => IpcResponse::ok_data("已转正为正式 OpenSpec 变更并绑定工作区", data),
                    Err(e) => IpcResponse::err(format!("{e:#}")),
                }
            }
        }
    }

    pub fn set_auto_mount_missing_repos(&self, workspace_id: Uuid, enabled: bool) -> Result<()> {
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let mut cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        if cfg.auto_mount_missing_repos != enabled {
            cfg.auto_mount_missing_repos = enabled;
            ws.flow_config = Some(cfg.clone());
            self.save_flow_config_disk(workspace_id, &cfg);
        }
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(())
    }

    pub fn update_repo_scope_suggestion_status(
        &self,
        workspace_id: Uuid,
        suggestion_id: &str,
        status: RepoScopeSuggestionStatus,
    ) -> Result<()> {
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let item = overlay
            .repo_scope_suggestions
            .iter_mut()
            .find(|s| s.id == suggestion_id)
            .with_context(|| format!("未找到仓库范围建议: {suggestion_id}"))?;
        item.status = status;
        item.updated_at = now_unix_ts();
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(())
    }

    pub fn converge_repo_scope_suggestions_for_repo(
        &self,
        workspace_id: Uuid,
        repo_name: &str,
        is_mount: bool,
    ) {
        let target = repo_name.trim();
        if target.is_empty() {
            return;
        }
        let changed = {
            let Ok(mut map) = self.workspaces.lock() else {
                return;
            };
            let ws = map.entry(workspace_id).or_default();
            let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
            let skey = active_overlay_key(&cfg);
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let now = now_unix_ts();
            let mut touched = false;
            for item in &mut overlay.repo_scope_suggestions {
                if item.repo_name != target {
                    continue;
                }
                if is_mount {
                    if item.status == RepoScopeSuggestionStatus::Pending {
                        match item.kind {
                            RepoScopeSuggestionKind::Missing
                            | RepoScopeSuggestionKind::Reference => {
                                item.status = RepoScopeSuggestionStatus::Applied;
                                item.updated_at = now;
                                touched = true;
                            }
                            RepoScopeSuggestionKind::Redundant => {
                                item.status = RepoScopeSuggestionStatus::Dismissed;
                                item.updated_at = now;
                                touched = true;
                            }
                            RepoScopeSuggestionKind::AutoMounted => {}
                        }
                    }
                } else if item.kind == RepoScopeSuggestionKind::AutoMounted
                    && matches!(
                        item.status,
                        RepoScopeSuggestionStatus::Pending | RepoScopeSuggestionStatus::Applied
                    )
                {
                    item.status = RepoScopeSuggestionStatus::Reverted;
                    item.updated_at = now;
                    touched = true;
                } else if item.status == RepoScopeSuggestionStatus::Pending {
                    match item.kind {
                        RepoScopeSuggestionKind::Redundant => {
                            item.status = RepoScopeSuggestionStatus::Applied;
                            item.updated_at = now;
                            touched = true;
                        }
                        RepoScopeSuggestionKind::Missing | RepoScopeSuggestionKind::Reference => {
                            item.status = RepoScopeSuggestionStatus::Dismissed;
                            item.updated_at = now;
                            touched = true;
                        }
                        RepoScopeSuggestionKind::AutoMounted => {}
                    }
                }
            }
            if touched {
                let snap = overlay.clone();
                Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
                self.mark_workspace_spec_dirty_locked(workspace_id, ws);
            }
            touched
        };
        if changed {
            self.notify_ui();
        }
    }

    fn handle_repo_list(&self, workspace_id: Uuid) -> IpcResponse {
        let Ok(store_guard) = self.store.lock() else {
            return IpcResponse::err("Store 锁异常");
        };
        let Some(store_arc) = store_guard.as_ref() else {
            return IpcResponse::err("未挂载 ProjectStore");
        };
        let Ok(store) = store_arc.lock() else {
            return IpcResponse::err("Store 锁异常");
        };
        let Some(ws) = store.get_workspace(workspace_id) else {
            return IpcResponse::err("未找到工作区");
        };
        let Some(proj) = store.get_project(ws.project_id) else {
            return IpcResponse::err("未找到根项目");
        };
        let payload = serde_json::json!({
            "mounted": ws.worktree_spec().map(|s| s.mounted_repos.clone()).unwrap_or_default(),
            "discovered": proj.discovered_repos,
        });
        IpcResponse::ok_data("仓库清单", payload)
    }

    fn handle_repo_add(
        &self,
        workspace_id: Uuid,
        repos: &[String],
        base: Option<&str>,
    ) -> IpcResponse {
        let op_lock = self.repo_op_lock(workspace_id);
        let _op_guard = op_lock.lock().unwrap_or_else(|e| e.into_inner());
        let pre_cfg = self.workspace_flow_config(workspace_id);
        let origin_change_key =
            (pre_cfg.mode != FlowMode::Scratch).then(|| active_overlay_key(&pre_cfg));

        let (mut ws, proj) = {
            let Ok(store_guard) = self.store.lock() else {
                return IpcResponse::err("Store 锁异常");
            };
            let Some(store_arc) = store_guard.as_ref() else {
                return IpcResponse::err("未挂载 ProjectStore");
            };
            let Ok(store) = store_arc.lock() else {
                return IpcResponse::err("Store 锁异常");
            };
            let Some(ws) = store.get_workspace(workspace_id).cloned() else {
                return IpcResponse::err("未找到工作区");
            };
            let Some(proj) = store.get_project(ws.project_id).cloned() else {
                return IpcResponse::err("未找到根项目");
            };
            (ws, proj)
        };

        let normalized_queries: Vec<String> = repos
            .iter()
            .map(|q| {
                if proj.find_repo(q).is_some() {
                    q.clone()
                } else {
                    let clean = strip_repo_query_prefix(q);
                    if proj.find_repo(&clean).is_some() {
                        clean
                    } else {
                        q.clone()
                    }
                }
            })
            .collect();

        let added = match add_sub_repos(&proj, &mut ws, &normalized_queries, base) {
            Ok(added) => added,
            Err(e) => return IpcResponse::err(format!("{e:#}")),
        };

        let updated_spec = ws.worktree_spec().cloned();
        let merged_ws = {
            let Ok(store_guard) = self.store.lock() else {
                return IpcResponse::err("Store 锁异常");
            };
            let Some(store_arc) = store_guard.as_ref() else {
                return IpcResponse::err("未挂载 ProjectStore");
            };
            let Ok(mut store) = store_arc.lock() else {
                return IpcResponse::err("Store 锁异常");
            };
            let Some(mut latest_ws) = store.get_workspace(workspace_id).cloned() else {
                return IpcResponse::err("未找到工作区");
            };
            if let (
                WorkspaceKind::Physical {
                    worktree_spec: dst_spec,
                    ..
                },
                Some(new_spec),
            ) = (&mut latest_ws.kind, updated_spec)
            {
                *dst_spec = Some(new_spec);
            }
            if let Err(e) = store.update_workspace(latest_ws.clone()) {
                return IpcResponse::err(format!("保存工作区失败: {e}"));
            }
            latest_ws
        };

        let flow_cfg = self.workspace_flow_config(workspace_id);
        let wt_spec = merged_ws.worktree_spec();
        let active_slug = (flow_cfg.mode != FlowMode::Scratch)
            .then(|| {
                flow_cfg
                    .active_change
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        wt_spec
                            .and_then(|s| s.change_slug.as_deref())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                    .map(str::to_string)
            })
            .flatten();
        let change_id = wt_spec
            .and_then(|s| s.change_id.clone())
            .or_else(|| flow_cfg.change_id.clone());
        let spec_root_opt = flow_cfg
            .spec_root
            .clone()
            .or_else(|| {
                wt_spec
                    .and_then(|s| s.mounted_repos.iter().find(|r| r.is_spec_hub))
                    .map(|r| r.worktree_path.clone())
            })
            .or_else(|| self.resolve_default_spec_root(workspace_id));

        let mut proposal_synced_paths = Vec::new();
        if let (Some(spec_root), Some(slug)) = (spec_root_opt.as_ref(), active_slug.as_deref()) {
            let prop_file = spec_root
                .join("openspec")
                .join("changes")
                .join(slug)
                .join("proposal.md");
            if prop_file.is_file() {
                let targets: Vec<(String, PathBuf)> = added
                    .iter()
                    .filter(|r| !r.is_spec_hub)
                    .map(|r| (r.repo_name.clone(), r.worktree_path.clone()))
                    .collect();
                if !targets.is_empty()
                    && let Ok(written) = sync_proposal_to_target_repos(
                        spec_root,
                        slug,
                        &targets,
                        change_id.as_deref(),
                    )
                {
                    proposal_synced_paths = written
                        .into_iter()
                        .map(|p| p.display().to_string())
                        .collect();
                }
            }
        }

        for r in &added {
            if !r.is_spec_hub {
                self.converge_repo_scope_suggestions_for_repo(workspace_id, &r.repo_name, true);
            }
        }

        self.refresh_workspace_prompt_files(workspace_id);

        let added_repos: Vec<String> = added.iter().map(|r| r.repo_name.clone()).collect();
        self.on_repos_mounted_cleanup_precheck_ignored(
            workspace_id,
            origin_change_key.as_deref(),
            &added_repos,
        );
        self.record_repo_topology_event(RepoTopologyEvent::Mounted {
            workspace_id,
            added_repos,
        });
        self.mark_workspace_spec_dirty(workspace_id);

        let business_repos: Vec<String> = wt_spec
            .map(|s| {
                s.business_repos()
                    .into_iter()
                    .map(|r| r.repo_name.clone())
                    .collect()
            })
            .unwrap_or_default();
        let primary_repo = wt_spec.and_then(|s| s.resolved_primary_repo());
        let is_multi_repo = business_repos.len() >= 2;
        let overall_design_path: Option<String> = if is_multi_repo {
            active_slug.as_deref().and_then(|slug| {
                primary_repo.as_deref().and_then(|pname| {
                    wt_spec
                        .and_then(|s| {
                            s.mounted_repos
                                .iter()
                                .find(|r| !r.is_spec_hub && r.repo_name == pname)
                        })
                        .map(|primary| {
                            resolve_subrepo_change_dir(
                                &primary.worktree_path,
                                slug,
                                change_id.as_deref(),
                            )
                            .join("overall-design.md")
                            .display()
                            .to_string()
                        })
                })
            })
        } else {
            None
        };

        let payload = serde_json::json!({
            "added": added,
            "business_repos": business_repos,
            "primary_repo": primary_repo,
            "is_multi_repo": is_multi_repo,
            "overall_design_path": overall_design_path,
            "proposal_synced_paths": proposal_synced_paths,
        });
        IpcResponse::ok_data(format!("已成功挂载 {} 个子仓库", added.len()), payload)
    }

    fn handle_repo_remove(&self, workspace_id: Uuid, repo: &str, force: bool) -> IpcResponse {
        let op_lock = self.repo_op_lock(workspace_id);
        let _op_guard = op_lock.lock().unwrap_or_else(|e| e.into_inner());

        let mut ws = {
            let Ok(store_guard) = self.store.lock() else {
                return IpcResponse::err("Store 锁异常");
            };
            let Some(store_arc) = store_guard.as_ref() else {
                return IpcResponse::err("未挂载 ProjectStore");
            };
            let Ok(store) = store_arc.lock() else {
                return IpcResponse::err("Store 锁异常");
            };
            let Some(ws) = store.get_workspace(workspace_id).cloned() else {
                return IpcResponse::err("未找到工作区");
            };
            ws
        };

        let clean_repo = strip_repo_query_prefix(repo);
        let business_repo_count = ws
            .worktree_spec()
            .map(|s| s.mounted_repos.iter().filter(|r| !r.is_spec_hub).count())
            .unwrap_or(0);
        let target_info = ws.worktree_spec().and_then(|s| {
            s.mounted_repos
                .iter()
                .find(|r| r.repo_name == repo || r.repo_name == clean_repo)
                .map(|r| (r.repo_name.clone(), r.worktree_path.clone(), r.is_spec_hub))
        });

        if let Some((_, wt_path, is_spec_hub)) = &target_info
            && !is_spec_hub
            && business_repo_count > 1
            && wt_path.exists()
        {
            let hook_opt = self
                .before_repo_remove
                .lock()
                .ok()
                .and_then(|g| g.clone());
            if let Some(hook) = hook_opt {
                hook(wt_path);
            }
        }

        let target_repo_name = target_info
            .as_ref()
            .map(|(n, _, _)| n.clone())
            .unwrap_or_else(|| repo.to_string());
        let removed_path = match remove_sub_repo_with_options(
            &mut ws,
            &target_repo_name,
            RemoveSubRepoOptions {
                force,
                allow_spec_hub: false,
                allow_last_business_repo: false,
                clean_untracked_change_dir: None,
            },
        ) {
            Ok(removed) => removed,
            Err(e) => return IpcResponse::err(format!("{e:#}")),
        };

        let updated_spec = ws.worktree_spec().cloned();
        {
            let Ok(store_guard) = self.store.lock() else {
                return IpcResponse::err("Store 锁异常");
            };
            let Some(store_arc) = store_guard.as_ref() else {
                return IpcResponse::err("未挂载 ProjectStore");
            };
            let Ok(mut store) = store_arc.lock() else {
                return IpcResponse::err("Store 锁异常");
            };
            let Some(mut latest_ws) = store.get_workspace(workspace_id).cloned() else {
                return IpcResponse::err("未找到工作区");
            };
            if let (
                WorkspaceKind::Physical {
                    worktree_spec: dst_spec,
                    ..
                },
                Some(new_spec),
            ) = (&mut latest_ws.kind, updated_spec)
            {
                *dst_spec = Some(new_spec);
            }
            if let Err(e) = store.update_workspace(latest_ws) {
                return IpcResponse::err(format!("保存工作区失败: {e}"));
            }
        }

        self.converge_repo_scope_suggestions_for_repo(workspace_id, &target_repo_name, false);
        self.refresh_workspace_prompt_files(workspace_id);
        self.record_repo_topology_event(RepoTopologyEvent::Removed {
            workspace_id,
            repo_name: target_repo_name,
            worktree_path: removed_path.clone(),
        });
        self.mark_workspace_spec_dirty(workspace_id);
        IpcResponse::ok_msg(format!("已移除子仓库 Worktree: {}", removed_path.display()))
    }

    fn handle_repo_suggest(
        &self,
        workspace_id: Uuid,
        source_agent: &str,
        repo: &str,
        kind: RepoScopeSuggestionKind,
        reason: &str,
        paused_planning: bool,
    ) -> IpcResponse {
        if kind == RepoScopeSuggestionKind::Reference {
            return IpcResponse::ok_msg(
                "聚合根下未挂载子仓已天然只读可读，无需申报或审批参考仓",
            );
        }
        let clean_reason = reason.trim();
        if clean_reason.is_empty() {
            return IpcResponse::err("建议原因 --reason 不能为空");
        }

        let (ws_snap, proj_snap) = {
            let Ok(store_guard) = self.store.lock() else {
                return IpcResponse::err("Store 锁异常");
            };
            let Some(store_arc) = store_guard.as_ref() else {
                return IpcResponse::err("未挂载 ProjectStore");
            };
            let Ok(store) = store_arc.lock() else {
                return IpcResponse::err("Store 锁异常");
            };
            let Some(ws) = store.get_workspace(workspace_id).cloned() else {
                return IpcResponse::err("未找到工作区");
            };
            let Some(proj) = store.get_project(ws.project_id).cloned() else {
                return IpcResponse::err("未找到根项目");
            };
            (ws, proj)
        };

        let flow_cfg = self.workspace_flow_config(workspace_id);
        let mounted_repos = ws_snap
            .worktree_spec()
            .map(|s| s.mounted_repos.as_slice())
            .unwrap_or(&[]);

        let raw_trimmed = repo.trim().trim_end_matches(['/', '\\']);
        let clean_query = strip_repo_query_prefix(repo);
        let query_path = Path::new(raw_trimmed);
        let direct_spec_hub = mounted_repos.iter().any(|r| {
            r.is_spec_hub
                && (r.repo_name == raw_trimmed
                    || r.repo_name == clean_query
                    || paths_equal(&r.origin_repo_path, query_path)
                    || paths_equal(&r.worktree_path, query_path))
        }) || proj_snap.spec_hub.as_ref().is_some_and(|h| {
            h.repo_name.as_deref() == Some(raw_trimmed)
                || h.repo_name.as_deref() == Some(clean_query.as_str())
                || paths_equal(&h.path, query_path)
        }) || flow_cfg
            .spec_root
            .as_ref()
            .is_some_and(|sr| paths_equal(sr, query_path));
        if direct_spec_hub {
            return IpcResponse::err(format!("需求总仓 {clean_query} 禁止上报范围建议"));
        }

        let Some(repo_meta) = proj_snap
            .find_repo(repo)
            .or_else(|| proj_snap.find_repo(&clean_query))
        else {
            return IpcResponse::err(format!(
                "在根项目 {} 中未找到子仓库: {repo}",
                proj_snap.name
            ));
        };
        let repo_name = repo_meta.name.clone();

        let is_spec_hub = mounted_repos.iter().any(|r| {
            r.is_spec_hub
                && (r.repo_name == repo_name
                    || paths_equal(&r.origin_repo_path, &repo_meta.abs_path)
                    || paths_equal(&r.worktree_path, &repo_meta.abs_path))
        }) || proj_snap.spec_hub.as_ref().is_some_and(|h| {
            h.repo_name.as_deref() == Some(repo_name.as_str())
                || paths_equal(&h.path, &repo_meta.abs_path)
        }) || flow_cfg
            .spec_root
            .as_ref()
            .is_some_and(|sr| paths_equal(sr, &repo_meta.abs_path));
        if is_spec_hub {
            return IpcResponse::err(format!("需求总仓 {repo_name} 禁止上报范围建议"));
        }

        let mounted_business = mounted_repos
            .iter()
            .any(|r| !r.is_spec_hub && r.repo_name == repo_name);
        match kind {
            RepoScopeSuggestionKind::Redundant | RepoScopeSuggestionKind::AutoMounted => {
                if !mounted_business {
                    return IpcResponse::err(format!(
                        "子仓库 {repo_name} 当前未作为业务仓挂载，不能上报 {} 建议",
                        kind.as_str()
                    ));
                }
            }
            RepoScopeSuggestionKind::Missing | RepoScopeSuggestionKind::Reference => {
                if mounted_business {
                    return IpcResponse::err(format!(
                        "子仓库 {repo_name} 当前已挂载，严禁上报 {} 建议",
                        kind.as_str()
                    ));
                }
            }
        }

        let src_agent = (!source_agent.trim().is_empty()).then(|| source_agent.trim().to_string());
        let now = now_unix_ts();
        let saved = {
            let Ok(mut map) = self.workspaces.lock() else {
                return IpcResponse::err("协同引擎锁异常");
            };
            let ws_state = map.entry(workspace_id).or_default();
            let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws_state);
            let skey = active_overlay_key(&cfg);
            let overlay =
                Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws_state, &skey);
            let item = if let Some(existing) = overlay.repo_scope_suggestions.iter_mut().find(|s| {
                s.repo_name == repo_name && s.status == RepoScopeSuggestionStatus::Pending
            }) {
                existing.kind = kind;
                existing.reason = clean_reason.to_string();
                existing.paused_planning = paused_planning;
                existing.source_agent = src_agent;
                existing.updated_at = now;
                existing.clone()
            } else {
                let created = RepoScopeSuggestion {
                    id: Uuid::new_v4().to_string(),
                    repo_name: repo_name.clone(),
                    kind,
                    reason: clean_reason.to_string(),
                    status: RepoScopeSuggestionStatus::Pending,
                    paused_planning,
                    source_agent: src_agent,
                    created_at: now,
                    updated_at: now,
                };
                overlay.repo_scope_suggestions.push(created.clone());
                created
            };
            if paused_planning && kind == RepoScopeSuggestionKind::Missing {
                overlay.design_sync_in_progress = false;
            }
            let snap = overlay.clone();
            Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
            self.mark_workspace_spec_dirty_locked(workspace_id, ws_state);
            item
        };

        self.notify_ui();
        IpcResponse::ok_data(
            format!("已记录仓库范围建议: {repo_name} ({})", kind.as_str()),
            serde_json::to_value(&saved).unwrap_or(serde_json::Value::Null),
        )
    }

    fn handle_repo_suggest_list(&self, workspace_id: Uuid) -> IpcResponse {
        let suggestions = {
            let Ok(mut map) = self.workspaces.lock() else {
                return IpcResponse::err("协同引擎锁异常");
            };
            let ws_state = map.entry(workspace_id).or_default();
            let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws_state);
            let skey = active_overlay_key(&cfg);
            let overlay =
                Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws_state, &skey);
            overlay.repo_scope_suggestions.clone()
        };
        IpcResponse::ok_data(
            format!("当前共 {} 条仓库范围建议", suggestions.len()),
            serde_json::to_value(&suggestions).unwrap_or(serde_json::Value::Null),
        )
    }

    /// 读取持久化保存的上次终端会话记录（优先内存缓存，冷启动读一次 terminals.json 并执行存量标签迁移）
    pub fn load_saved_terminals(&self, workspace_id: Uuid) -> Vec<SavedTerminalEntry> {
        if let Ok(mut map) = self.workspaces.lock() {
            let ws = map.entry(workspace_id).or_default();
            if let Some(cached) = &ws.saved_terminals {
                return cached.clone();
            }
            let path = self
                .arbiter_home
                .join("workspaces")
                .join(workspace_id.to_string())
                .join("terminals.json");
            let mut entries: Vec<SavedTerminalEntry> = fs::read_to_string(&path)
                .ok()
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_default();
            let mut migrated_any = false;
            for entry in &mut entries {
                if Self::normalize_legacy_phase_tag(entry) {
                    migrated_any = true;
                }
            }
            if migrated_any && let Ok(raw) = serde_json::to_string_pretty(&entries) {
                let _ = fs::write(&path, raw);
            }
            ws.saved_terminals = Some(entries.clone());
            return entries;
        }
        Vec::new()
    }

    /// 移除单条已保存但不再需要自动恢复的终端记录
    pub fn remove_saved_terminal_entry(&self, workspace_id: Uuid, agent_name: &str) {
        let mut entries = self.load_saved_terminals(workspace_id);
        let before = entries.len();
        entries.retain(|e| e.agent_name != agent_name);
        if entries.len() != before {
            let path = self
                .arbiter_home
                .join("workspaces")
                .join(workspace_id.to_string())
                .join("terminals.json");
            if let Ok(raw) = serde_json::to_vec_pretty(&entries) {
                let _ = arbiter_workspace::atomic_write_bytes(&path, &raw, false);
            }
            if let Ok(mut map) = self.workspaces.lock() {
                map.entry(workspace_id).or_default().saved_terminals = Some(entries);
            }
            self.notify_ui();
        }
    }

    /// 清除保存的历史终端会话快照
    pub fn clear_saved_terminals(&self, workspace_id: Uuid) {
        let path = self
            .arbiter_home
            .join("workspaces")
            .join(workspace_id.to_string())
            .join("terminals.json");
        let _ = fs::remove_file(path);
        if let Ok(mut map) = self.workspaces.lock() {
            map.entry(workspace_id).or_default().saved_terminals = Some(Vec::new());
        }
        self.notify_ui();
    }

    /// 清空当前工作区的跨终端协同记录
    pub fn clear_timeline_events(&self, workspace_id: Uuid) {
        if let Ok(mut map) = self.workspaces.lock()
            && let Some(ws) = map.get_mut(&workspace_id)
        {
            ws.timeline.clear();
        }
        let path = self
            .arbiter_home
            .join("workspaces")
            .join(workspace_id.to_string())
            .join("swarm-timeline.jsonl");
        let _ = fs::write(path, "");
        self.notify_ui();
    }

    /// 删除指定索引的一条跨终端协同记录
    pub fn delete_timeline_event(&self, workspace_id: Uuid, index: usize) {
        let updated: Option<Vec<TimelineEvent>> =
            self.workspaces.lock().ok().and_then(|mut map| {
                let ws = map.get_mut(&workspace_id)?;
                if index >= ws.timeline.len() {
                    return None;
                }
                ws.timeline.remove(index);
                Some(ws.timeline.clone())
            });
        if let Some(list) = updated {
            let dir = self
                .arbiter_home
                .join("workspaces")
                .join(workspace_id.to_string());
            let _ = fs::create_dir_all(&dir);
            let mut content = String::new();
            for ev in &list {
                if let Ok(line) = serde_json::to_string(ev) {
                    content.push_str(&line);
                    content.push('\n');
                }
            }
            let _ = fs::write(dir.join("swarm-timeline.jsonl"), content);
            self.notify_ui();
        }
    }

    fn load_saved_terminals_disk_only(arbiter_home: &Path, workspace_id: Uuid) -> Vec<SavedTerminalEntry> {
        Self::try_load_saved_terminals_disk(arbiter_home, workspace_id).unwrap_or_default()
    }

    fn try_load_saved_terminals_disk(
        arbiter_home: &Path,
        workspace_id: Uuid,
    ) -> Result<Vec<SavedTerminalEntry>> {
        let path = arbiter_home
            .join("workspaces")
            .join(workspace_id.to_string())
            .join("terminals.json");
        match fs::read(&path) {
            Ok(raw) => serde_json::from_slice(&raw)
                .with_context(|| format!("解析终端快照失败: {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e).with_context(|| format!("读取终端快照失败: {}", path.display())),
        }
    }

    fn remove_agent_from_saved_cache(
        arbiter_home: &Path,
        workspace_id: Uuid,
        ws_state: &mut WorkspaceSwarmState,
        agent_name: &str,
    ) {
        if ws_state.saved_terminals.is_none() {
            ws_state.saved_terminals = Some(Self::load_saved_terminals_disk_only(
                arbiter_home,
                workspace_id,
            ));
        }
        if let Some(saved) = ws_state.saved_terminals.as_mut() {
            saved.retain(|e| e.agent_name != agent_name);
        }
    }

    fn save_terminals_disk(&self, workspace_id: Uuid, ws_state: &mut WorkspaceSwarmState) {
        let result = self.terminal_snapshot_base(workspace_id, ws_state)
            .and_then(|saved| {
                self.write_terminals_snapshot(workspace_id, &ws_state.terminals, saved, None)
            });
        match result {
            Ok(entries) => ws_state.saved_terminals = Some(entries),
            Err(e) => eprintln!("[arbiter-swarm] {e:#}"),
        }
    }

    fn terminal_snapshot_base(
        &self,
        workspace_id: Uuid,
        ws_state: &WorkspaceSwarmState,
    ) -> Result<Vec<SavedTerminalEntry>> {
        if self.is_workspace_restored(workspace_id) {
            Ok(Vec::new())
        } else if let Some(saved) = &ws_state.saved_terminals {
            Ok(saved.clone())
        } else {
            // Do not overwrite an unknown snapshot on a read/parse error.
            Self::try_load_saved_terminals_disk(&self.arbiter_home, workspace_id)
        }
    }

    fn find_saved_terminal(
        entries: &[SavedTerminalEntry],
        host_id: Option<Uuid>,
        name: &str,
    ) -> Option<usize> {
        host_id.and_then(|id| entries.iter().position(|e| e.host_terminal_id == Some(id)))
            .or_else(|| entries.iter().position(|e| {
                e.agent_name == name && (host_id.is_none() || e.host_terminal_id.is_none())
            }))
    }

    fn write_terminals_snapshot(
        &self,
        workspace_id: Uuid,
        terminals: &[Arc<ManagedTerminal>],
        mut entries: Vec<SavedTerminalEntry>,
        next_focus: Option<&str>,
    ) -> Result<Vec<SavedTerminalEntry>> {
        let path = self
            .arbiter_home
            .join("workspaces")
            .join(workspace_id.to_string())
            .join("terminals.json");
        let live_entries: Vec<SavedTerminalEntry> = terminals
            .iter()
            .map(|t| SavedTerminalEntry {
                agent_name: t.agent_name.clone(),
                provider_id: t.provider_id.clone(),
                role: t.role.clone(),
                model: t.model(),
                effort: t.effort(),
                phase_tag: t.phase_tag(),
                phase_tag_migrated: t.phase_tag_migrated(),
                session_id: t.session_id(),
                session_title: t.session_title(),
                custom_title: t.custom_title(),
                auto_titled: t.auto_titled(),
                is_active: next_focus.map_or_else(|| t.is_selected(), |name| name == t.agent_name),
                created_at_unix: t.created_at_unix,
                host_terminal_id: t.host_terminal_id(),
            })
            .collect();

        let live_has_active = live_entries.iter().any(|e| e.is_active);
        if live_has_active {
            for item in &mut entries {
                item.is_active = false;
            }
        }
        for live in live_entries {
            let matched_idx = Self::find_saved_terminal(&entries, live.host_terminal_id, &live.agent_name);
            if let Some(idx) = matched_idx {
                let prev_active = entries[idx].is_active;
                entries[idx] = live;
                if !live_has_active {
                    entries[idx].is_active = prev_active;
                }
            } else {
                entries.push(live);
            }
        }
        let bytes = serde_json::to_vec_pretty(&entries)?;
        arbiter_workspace::atomic_write_bytes(&path, &bytes, false)
            .with_context(|| format!("写入终端快照失败: {}", path.display()))?;
        Ok(entries)
    }

    fn ensure_session_records_loaded<'a>(
        &self,
        workspace_id: Uuid,
        ws_state: &'a mut WorkspaceSwarmState,
    ) -> &'a mut Vec<WorkspaceSessionRecord> {
        if ws_state.session_records.is_none() {
            let path = self
                .arbiter_home
                .join("workspaces")
                .join(workspace_id.to_string())
                .join("sessions.json");
            let loaded = fs::read_to_string(path)
                .ok()
                .and_then(|raw| serde_json::from_str::<Vec<WorkspaceSessionRecord>>(&raw).ok())
                .unwrap_or_default();
            ws_state.session_records = Some(loaded);
        }
        ws_state.session_records.get_or_insert_with(Vec::new)
    }

    fn save_session_records_disk(&self, workspace_id: Uuid, ws_state: &WorkspaceSwarmState) {
        let Some(records) = ws_state.session_records.as_ref() else {
            return;
        };
        let dir = self
            .arbiter_home
            .join("workspaces")
            .join(workspace_id.to_string());
        let _ = fs::create_dir_all(&dir);
        if let Ok(raw) = serde_json::to_string_pretty(records) {
            let _ = fs::write(dir.join("sessions.json"), raw);
        }
    }

    fn upsert_session_record_in_state(
        &self,
        workspace_id: Uuid,
        ws_state: &mut WorkspaceSwarmState,
        record: WorkspaceSessionRecord,
    ) {
        if record.session_id.trim().is_empty() || record.provider_id == "shell" {
            return;
        }
        {
            let list = self.ensure_session_records_loaded(workspace_id, ws_state);
            if let Some(existing) = list
                .iter_mut()
                .find(|r| r.provider_id == record.provider_id && r.session_id == record.session_id)
            {
                if !record.title.trim().is_empty() {
                    existing.title = record.title;
                }
                if record.custom_title.is_some() {
                    existing.custom_title = record.custom_title;
                }
                if record.auto_titled {
                    existing.auto_titled = true;
                }
                if record.cwd.is_some() {
                    existing.cwd = record.cwd;
                }
                if record.updated_at >= existing.updated_at {
                    existing.updated_at = record.updated_at;
                }
            } else {
                list.push(record);
            }
            list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        }
        self.save_session_records_disk(workspace_id, ws_state);
    }

    /// 读取指定工作空间持久化的会话归属列表（按更新时间降序）
    pub fn workspace_session_records(&self, workspace_id: Uuid) -> Vec<WorkspaceSessionRecord> {
        let Ok(mut map) = self.workspaces.lock() else {
            return Vec::new();
        };
        let ws_state = map.entry(workspace_id).or_default();
        self.ensure_session_records_loaded(workspace_id, ws_state)
            .clone()
    }

    /// 新增或更新工作空间级会话归属记录
    pub fn upsert_workspace_session(&self, workspace_id: Uuid, record: WorkspaceSessionRecord) {
        if let Ok(mut map) = self.workspaces.lock() {
            let ws_state = map.entry(workspace_id).or_default();
            self.upsert_session_record_in_state(workspace_id, ws_state, record);
        }
    }

    fn remove_session_in_state(
        &self,
        workspace_id: Uuid,
        ws_state: &mut WorkspaceSwarmState,
        provider_id: &str,
        session_id: &str,
    ) {
        {
            let list = self.ensure_session_records_loaded(workspace_id, ws_state);
            let prev_len = list.len();
            list.retain(|r| !(r.provider_id == provider_id && r.session_id == session_id));
            if list.len() != prev_len {
                self.save_session_records_disk(workspace_id, ws_state);
            }
        }
        if let Some(saved) = ws_state.saved_terminals.as_mut() {
            let mut touched = false;
            for entry in saved.iter_mut() {
                if entry.provider_id == provider_id
                    && entry.session_id.as_deref() == Some(session_id)
                {
                    entry.session_id = None;
                    touched = true;
                }
            }
            if touched {
                let path = self
                    .arbiter_home
                    .join("workspaces")
                    .join(workspace_id.to_string())
                    .join("terminals.json");
                if let Ok(raw) = serde_json::to_vec_pretty(saved) {
                    let _ = arbiter_workspace::atomic_write_bytes(&path, &raw, false);
                }
            }
        }
    }

    /// 从工作空间持久化会话与恢复记录中移除指定原生会话
    pub fn remove_workspace_session(
        &self,
        workspace_id: Uuid,
        provider_id: &str,
        session_id: &str,
    ) {
        if let Ok(mut map) = self.workspaces.lock() {
            let ws_state = map.entry(workspace_id).or_default();
            self.remove_session_in_state(workspace_id, ws_state, provider_id, session_id);
        }
    }

    fn purge_session_in_state(
        &self,
        workspace_id: Uuid,
        ws_state: &mut WorkspaceSwarmState,
        provider_id: &str,
        session_id: &str,
    ) {
        {
            let list = self.ensure_session_records_loaded(workspace_id, ws_state);
            let prev_len = list.len();
            list.retain(|r| !(r.provider_id == provider_id && r.session_id == session_id));
            if list.len() != prev_len {
                self.save_session_records_disk(workspace_id, ws_state);
            }
        }
        let dir = self
            .arbiter_home
            .join("workspaces")
            .join(workspace_id.to_string());
        let term_path = dir.join("terminals.json");
        if ws_state.saved_terminals.is_none()
            && let Ok(raw) = fs::read_to_string(&term_path)
            && let Ok(parsed) = serde_json::from_str::<Vec<SavedTerminalEntry>>(&raw)
        {
            ws_state.saved_terminals = Some(parsed);
        }
        if let Some(saved) = ws_state.saved_terminals.as_mut() {
            let prev_len = saved.len();
            saved.retain(|e| {
                !(e.provider_id == provider_id && e.session_id.as_deref() == Some(session_id))
            });
            if saved.len() != prev_len
                && let Ok(raw) = serde_json::to_vec_pretty(saved)
            {
                let _ = arbiter_workspace::atomic_write_bytes(&term_path, &raw, false);
            }
        }
    }

    /// 更新指定工作空间历史会话的原生标题（未设置 custom_title 且标题变化时写入）
    pub fn update_workspace_session_title(
        &self,
        workspace_id: Uuid,
        provider_id: &str,
        session_id: &str,
        new_title: &str,
    ) -> bool {
        let trimmed = new_title.trim();
        if trimmed.is_empty() {
            return false;
        }
        let Ok(mut map) = self.workspaces.lock() else {
            return false;
        };
        let ws_state = map.entry(workspace_id).or_default();
        let changed = {
            let list = self.ensure_session_records_loaded(workspace_id, ws_state);
            if let Some(rec) = list
                .iter_mut()
                .find(|r| r.provider_id == provider_id && r.session_id == session_id)
                && rec.custom_title.is_none()
                && !rec.auto_titled
                && rec.title != trimmed
            {
                rec.title = trimmed.to_string();
                true
            } else {
                false
            }
        };
        if changed {
            self.save_session_records_disk(workspace_id, ws_state);
        }
        changed
    }

    /// 彻底清除错位归属工作区的历史会话记录及其 saved_terminals 条目（避免重启后空壳复活）
    pub fn purge_misplaced_saved_terminal(
        &self,
        workspace_id: Uuid,
        provider_id: &str,
        session_id: &str,
    ) {
        if let Ok(mut map) = self.workspaces.lock() {
            let ws_state = map.entry(workspace_id).or_default();
            self.purge_session_in_state(workspace_id, ws_state, provider_id, session_id);
        }
    }

    /// 从所有非 keep_ws 工作空间的持久化会话与恢复记录中移除指定原生会话
    pub fn purge_session_everywhere_except(
        &self,
        workspace_ids: &[Uuid],
        keep_ws: Uuid,
        provider_id: &str,
        session_id: &str,
    ) {
        if let Ok(mut map) = self.workspaces.lock() {
            let mut targets: HashSet<Uuid> = workspace_ids.iter().copied().collect();
            targets.extend(map.keys().copied());
            for ws_id in targets {
                if ws_id == keep_ws {
                    continue;
                }
                let ws_state = map.entry(ws_id).or_default();
                self.purge_session_in_state(ws_id, ws_state, provider_id, session_id);
            }
        }
    }

    /// 从所有工作空间的持久化会话与恢复记录中移除指定原生会话（避免跨空间残留幽灵记录）
    pub fn remove_workspace_session_everywhere(
        &self,
        workspace_ids: &[Uuid],
        provider_id: &str,
        session_id: &str,
    ) {
        if let Ok(mut map) = self.workspaces.lock() {
            let mut targets: HashSet<Uuid> = workspace_ids.iter().copied().collect();
            targets.extend(map.keys().copied());
            for ws_id in targets {
                let ws_state = map.entry(ws_id).or_default();
                self.remove_session_in_state(ws_id, ws_state, provider_id, session_id);
            }
        }
    }

    /// 将运行中（或已退出）终端连同投递队列与会话归属迁移至另一工作空间
    pub fn move_terminal_to_workspace(
        &self,
        from_ws: Uuid,
        to_ws: Uuid,
        agent_name: &str,
    ) -> Result<Option<(String, Option<String>)>> {
        if from_ws == to_ws {
            return Ok(None);
        }
        let to_is_active = self.active_workspace_id() == Some(to_ws);
        let Ok(mut map) = self.workspaces.lock() else {
            anyhow::bail!("工作区状态锁异常");
        };
        if let Some(target_state) = map.get(&to_ws)
            && target_state
                .terminals
                .iter()
                .any(|t| t.agent_name == agent_name)
        {
            anyhow::bail!("目标空间已存在同名终端 @{agent_name}");
        }

        let (moved_term, moved_inbox, moved_delivery, moved_forced) = {
            let Some(from_state) = map.get_mut(&from_ws) else {
                return Ok(None);
            };
            let Some(pos) = from_state
                .terminals
                .iter()
                .position(|t| t.agent_name == agent_name)
            else {
                return Ok(None);
            };
            let term = from_state.terminals.remove(pos);
            let inbox = from_state.inboxes.remove(agent_name);
            let delivery = from_state.in_flight.remove(agent_name);
            let forced = from_state.forced_deliveries.remove(agent_name);
            if !self.is_workspace_restored(from_ws) {
                Self::remove_agent_from_saved_cache(
                    &self.arbiter_home,
                    from_ws,
                    from_state,
                    agent_name,
                );
            }
            if term.provider_id != "shell"
                && let Some(sid) = term.session_id()
            {
                let list = self.ensure_session_records_loaded(from_ws, from_state);
                let prev_len = list.len();
                list.retain(|r| !(r.provider_id == term.provider_id && r.session_id == sid));
                if list.len() != prev_len {
                    self.save_session_records_disk(from_ws, from_state);
                }
            }
            self.save_terminals_disk(from_ws, from_state);
            Self::save_inboxes_disk_locked(&self.arbiter_home, from_ws, from_state);
            (term, inbox, delivery, forced)
        };

        moved_term.set_workspace_id(to_ws);
        let provider_id = moved_term.provider_id.clone();
        let sid_opt = moved_term.session_id();
        {
            let to_state = map.entry(to_ws).or_default();
            if let Some(inbox) = moved_inbox {
                to_state.inboxes.insert(agent_name.to_string(), inbox);
            }
            if let Some(delivery) = moved_delivery {
                to_state.in_flight.insert(agent_name.to_string(), delivery);
            }
            if let Some(forced) = moved_forced {
                to_state.forced_deliveries.insert(agent_name.to_string(), forced);
            }
            if provider_id != "shell"
                && let Some(ref sid) = sid_opt
            {
                let rec = WorkspaceSessionRecord {
                    provider_id: provider_id.clone(),
                    session_id: sid.clone(),
                    title: moved_term.session_title().unwrap_or_default(),
                    custom_title: moved_term.custom_title(),
                    auto_titled: moved_term.auto_titled(),
                    cwd: Some(moved_term.cwd.clone()),
                    updated_at: now_unix().max(0) as u64,
                };
                self.upsert_session_record_in_state(to_ws, to_state, rec);
            }
            to_state.terminals.push(moved_term);
            if !to_is_active && to_state.backgrounded_at.is_none() {
                to_state.backgrounded_at = Some(Instant::now());
            }
            self.save_terminals_disk(to_ws, to_state);
            Self::save_inboxes_disk_locked(&self.arbiter_home, to_ws, to_state);
        }
        drop(map);
        self.notify_ui();
        Ok(Some((provider_id, sid_opt)))
    }

    /// 汇总给定工作空间集合中所有已被明确认领的 `(provider_id, session_id) -> ws_id` 映射
    pub fn all_claimed_session_owners(
        &self,
        workspace_ids: &[Uuid],
    ) -> HashMap<(String, String), Uuid> {
        let mut owners = HashMap::new();
        let Ok(mut map) = self.workspaces.lock() else {
            return owners;
        };
        for &ws_id in workspace_ids {
            let ws_state = map.entry(ws_id).or_default();
            for term in &ws_state.terminals {
                if term.provider_id != "shell"
                    && let Some(sid) = term.session_id()
                {
                    owners.insert((term.provider_id.clone(), sid), ws_id);
                }
            }
            let recs = self.ensure_session_records_loaded(ws_id, ws_state);
            for r in recs.iter() {
                owners
                    .entry((r.provider_id.clone(), r.session_id.clone()))
                    .or_insert(ws_id);
            }
        }
        owners
    }

    // ==================== SpecFlow 统一编排引擎 ====================

    fn ensure_flow_config_locked(
        arbiter_home: &PathBuf,
        ws_id: Uuid,
        ws: &mut WorkspaceSwarmState,
    ) -> WorkspaceFlowConfig {
        if ws.flow_config.is_none() {
            match Self::load_flow_config_disk(arbiter_home, ws_id) {
                Ok(loaded) => ws.flow_config = Some(loaded),
                Err(e) => eprintln!("[arbiter-swarm] {e:#}"),
            }
        }
        ws.flow_config.clone().unwrap_or_default()
    }

    fn flow_config_path(arbiter_home: &Path, ws_id: Uuid) -> PathBuf {
        arbiter_home.join("workspaces").join(ws_id.to_string()).join("spec_flow.json")
    }

    fn load_flow_config_disk(arbiter_home: &Path, ws_id: Uuid) -> Result<WorkspaceFlowConfig> {
        let path = Self::flow_config_path(arbiter_home, ws_id);
        match fs::read(&path) {
            Ok(raw) => serde_json::from_slice(&raw)
                .with_context(|| format!("解析 spec_flow.json 失败: {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(WorkspaceFlowConfig::default()),
            Err(e) => Err(e).with_context(|| format!("读取 spec_flow.json 失败: {}", path.display())),
        }
    }

    fn review_flow_config_locked(&self, ws_id: Uuid, ws: &WorkspaceSwarmState) -> Result<WorkspaceFlowConfig> {
        match &ws.flow_config {
            Some(cfg) => Ok(cfg.clone()),
            None => Self::load_flow_config_disk(&self.arbiter_home, ws_id),
        }
    }

    fn save_flow_config_disk(&self, ws_id: Uuid, cfg: &WorkspaceFlowConfig) {
        if let Err(e) = self.try_save_flow_config_disk(ws_id, cfg) {
            eprintln!("[arbiter-swarm] {e:#}");
        }
    }

    /// 严格原子落盘 `spec_flow.json`（严禁 `let _ =` 吞错）
    fn try_save_flow_config_disk(&self, ws_id: Uuid, cfg: &WorkspaceFlowConfig) -> Result<()> {
        let path = Self::flow_config_path(&self.arbiter_home, ws_id);
        let raw = serde_json::to_string_pretty(cfg)
            .with_context(|| format!("序列化 spec_flow.json 失败（工作区 {ws_id}）"))?;
        arbiter_workspace::atomic_write_bytes(&path, raw.as_bytes(), false)
            .with_context(|| format!("写入 spec_flow.json 失败: {}", path.display()))
    }

    fn load_overlay_disk(
        arbiter_home: &Path,
        ws_id: Uuid,
        storage_key: &str,
    ) -> FlowRuntimeOverlay {
        let mut loaded = Self::read_overlay_disk(arbiter_home, ws_id, storage_key);
        loaded.design_sync_in_progress = false;
        let before_len = loaded.tasks.len();
        loaded.tasks.retain(|t| !t.key.starts_with("STAGE-"));
        let mut dirty = loaded.tasks.len() != before_len;
        let now = now_unix_ts();
        for t in &mut loaded.tasks {
            if t.review_delivered && t.review_dispatch_state == ReviewDispatchState::Idle {
                t.review_dispatch_state = ReviewDispatchState::Delivered;
                dirty = true;
            }
            if is_manual_acceptance_task(t)
                && t.status == SwarmTaskStatus::Doing
                && t.assignee
                    .as_deref()
                    .is_some_and(|a| !a.trim().is_empty() && !is_human_actor(a))
            {
                t.status = SwarmTaskStatus::Todo;
                t.assignee = None;
                t.reviewer = None;
                t.clear_review_dispatch();
                t.stop_hook_hint = false;
                t.updated_at = now;
                dirty = true;
            }
        }
        for s in &mut loaded.repo_scope_suggestions {
            if s.kind == RepoScopeSuggestionKind::Reference
                && (s.status == RepoScopeSuggestionStatus::Pending || s.paused_planning)
            {
                s.status = RepoScopeSuggestionStatus::Dismissed;
                s.paused_planning = false;
                s.updated_at = now;
                dirty = true;
            }
        }
        if dirty {
            Self::save_overlay_disk(&arbiter_home.to_path_buf(), ws_id, storage_key, &loaded);
        }
        Self::requeue_stranded_review_dispatches(arbiter_home, ws_id, storage_key, &mut loaded);
        loaded
    }

    /// 冷加载：Queued/InFlight 且既无收件箱包也无内存待拉起请求的任务，重置为可重新派发
    fn requeue_stranded_review_dispatches(
        arbiter_home: &Path,
        ws_id: Uuid,
        storage_key: &str,
        overlay: &mut FlowRuntimeOverlay,
    ) {
        let inbox_dids = Self::persisted_inbox_review_dids(arbiter_home, ws_id);
        let mut dirty = false;
        for task in &mut overlay.tasks {
            if task.status != SwarmTaskStatus::Review
                || !matches!(
                    task.review_dispatch_state,
                    ReviewDispatchState::Queued | ReviewDispatchState::InFlight
                )
            {
                continue;
            }
            let did = task.active_review_dispatch_id.as_deref().unwrap_or("");
            if !did.is_empty() && inbox_dids.iter().any(|d| d == did) {
                continue;
            }
            task.reviewer = None;
            task.clear_review_dispatch();
            dirty = true;
        }
        if dirty {
            Self::save_overlay_disk(&arbiter_home.to_path_buf(), ws_id, storage_key, overlay);
        }
    }

    fn persisted_inbox_review_dids(arbiter_home: &Path, ws_id: Uuid) -> Vec<String> {
        let path = Self::inbox_file_path(arbiter_home, ws_id);
        let Ok(raw) = fs::read_to_string(&path) else {
            return Vec::new();
        };
        let Ok(persisted) = serde_json::from_str::<PersistedWorkspaceInbox>(&raw) else {
            return Vec::new();
        };
        persisted
            .inboxes
            .values()
            .flat_map(|queue| queue.iter())
            .filter_map(|message| message.review_dispatch_id.clone())
            .collect()
    }

    fn read_overlay_disk(arbiter_home: &Path, ws_id: Uuid, storage_key: &str) -> FlowRuntimeOverlay {
        let path = arbiter_home.join("workspaces").join(ws_id.to_string())
            .join("flows").join(format!("{storage_key}.json"));
        fs::read(&path).ok().and_then(|raw| serde_json::from_slice(&raw).ok()).unwrap_or_default()
    }

    fn ensure_overlay_locked<'a>(
        arbiter_home: &PathBuf,
        ws_id: Uuid,
        ws: &'a mut WorkspaceSwarmState,
        storage_key: &str,
    ) -> &'a mut FlowRuntimeOverlay {
        if !ws.flow_overlays.contains_key(storage_key) {
            let loaded = Self::load_overlay_disk(arbiter_home, ws_id, storage_key);
            ws.flow_overlays.insert(storage_key.to_string(), loaded);
        }
        ws.flow_overlays.entry(storage_key.to_string()).or_default()
    }

    fn save_overlay_disk(
        arbiter_home: &PathBuf,
        ws_id: Uuid,
        storage_key: &str,
        overlay: &FlowRuntimeOverlay,
    ) {
        if let Err(e) = Self::write_overlay_disk(arbiter_home, ws_id, storage_key, overlay) {
            eprintln!("[arbiter-swarm] {e:#}");
        }
    }

    fn write_overlay_disk(
        arbiter_home: &Path,
        ws_id: Uuid,
        storage_key: &str,
        overlay: &FlowRuntimeOverlay,
    ) -> Result<()> {
        let path = arbiter_home
            .join("workspaces")
            .join(ws_id.to_string())
            .join("flows")
            .join(format!("{storage_key}.json"));
        let bytes = serde_json::to_vec_pretty(overlay)?;
        arbiter_workspace::atomic_write_bytes(&path, &bytes, false)
            .with_context(|| format!("写入工作区任务快照失败: {}", path.display()))
    }

    fn mark_stop_hook_hint_locked(
        arbiter_home: &PathBuf,
        ws_id: Uuid,
        ws: &mut WorkspaceSwarmState,
        agent_name: &str,
    ) -> bool {
        if is_human_actor(agent_name) {
            return false;
        }
        let cfg = Self::ensure_flow_config_locked(arbiter_home, ws_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(arbiter_home, ws_id, ws, &skey);
        let mut touched = false;
        for t in &mut overlay.tasks {
            if t.status == SwarmTaskStatus::Doing
                && t.assignee.as_deref() == Some(agent_name)
                && !t.stop_hook_hint
                && !is_manual_acceptance_task(t)
                && !t.assignee.as_deref().is_some_and(is_human_actor)
            {
                t.stop_hook_hint = true;
                touched = true;
            }
        }
        if touched {
            let snap = overlay.clone();
            Self::save_overlay_disk(arbiter_home, ws_id, &skey, &snap);
        }
        touched
    }

    /// 终端恢复忙碌时清除其名下进行中任务的 stop_hook_hint 提示
    fn clear_stop_hook_hint_for_agent_locked(
        arbiter_home: &PathBuf,
        ws_id: Uuid,
        ws: &mut WorkspaceSwarmState,
        agent_name: &str,
    ) -> bool {
        let cfg = Self::ensure_flow_config_locked(arbiter_home, ws_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(arbiter_home, ws_id, ws, &skey);
        let mut touched = false;
        for t in &mut overlay.tasks {
            if t.status == SwarmTaskStatus::Doing
                && t.assignee.as_deref() == Some(agent_name)
                && t.stop_hook_hint
            {
                t.stop_hook_hint = false;
                touched = true;
            }
        }
        if touched {
            let snap = overlay.clone();
            Self::save_overlay_disk(arbiter_home, ws_id, &skey, &snap);
        }
        touched
    }

    pub fn workspace_flow_config(&self, workspace_id: Uuid) -> WorkspaceFlowConfig {
        let Ok(mut map) = self.workspaces.lock() else {
            return WorkspaceFlowConfig::default();
        };
        let ws = map.entry(workspace_id).or_default();
        Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws)
    }

    pub fn set_workspace_flow_config(&self, workspace_id: Uuid, mut cfg: WorkspaceFlowConfig) {
        if let Ok(mut map) = self.workspaces.lock() {
            let ws = map.entry(workspace_id).or_default();
            let prev = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
            let binding_changed = prev.spec_root != cfg.spec_root
                || prev.active_change != cfg.active_change
                || prev.mode != cfg.mode
                || prev.change_id != cfg.change_id;
            cfg.flow_bind_gen = prev.flow_bind_gen.max(cfg.flow_bind_gen);
            cfg.next_critic_dispatch_id =
                prev.next_critic_dispatch_id.max(cfg.next_critic_dispatch_id);
            for (agent, count) in &prev.critic_dispatch_counts_by_agent {
                let entry = cfg.critic_dispatch_counts_by_agent.entry(agent.clone()).or_insert(0);
                *entry = (*entry).max(*count);
            }
            if binding_changed {
                cfg.flow_bind_gen = cfg.flow_bind_gen.saturating_add(1).max(1);
                let new_key = if prev.spec_root != cfg.spec_root || active_overlay_key(&prev) == active_overlay_key(&cfg) {
                    format!("__root_switched_{}", cfg.flow_bind_gen)
                } else {
                    active_overlay_key(&cfg)
                };
                Self::cancel_pending_code_reviews_locked(
                    &self.arbiter_home,
                    &self.pending_code_reviews,
                    workspace_id,
                    ws,
                    CancelScope::ChangeSwitched {
                        new_change_key: new_key,
                    },
                    "工作区已切换至其他变更",
                );
            }
            ws.flow_bind_gen = ws.flow_bind_gen.max(cfg.flow_bind_gen);
            ws.last_spec_fingerprint = 0;
            ws.flow_config = Some(cfg.clone());
            self.save_flow_config_disk(workspace_id, &cfg);
            self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        }
        self.refresh_workspace_prompt_files(workspace_id);
        self.notify_ui();
    }

    /// 仅更新指定工作区内目标终端的阶段标签（防跨工作区同名串台）
    pub fn set_terminal_phase_tag_in_workspace(
        &self,
        workspace_id: Uuid,
        agent_name: &str,
        phase_tag: Option<String>,
        mark_migrated: bool,
    ) -> bool {
        let clean = agent_name.trim().trim_start_matches('@');
        if clean.is_empty() {
            return false;
        }
        let touched = if let Ok(mut map) = self.workspaces.lock()
            && let Some(ws_state) = map.get_mut(&workspace_id)
        {
            let mut changed = false;
            for term in &ws_state.terminals {
                if term.agent_name == clean {
                    let tag_changed = term.set_phase_tag(phase_tag.clone());
                    let mig_changed = if mark_migrated {
                        term.set_phase_tag_migrated(true)
                    } else {
                        false
                    };
                    if tag_changed || mig_changed {
                        changed = true;
                    }
                }
            }
            if changed {
                self.save_terminals_disk(workspace_id, ws_state);
            }
            changed
        } else {
            false
        };
        if touched {
            self.refresh_workspace_prompt_files(workspace_id);
            self.notify_ui();
        }
        touched
    }

    /// 仅在当前工作区内原子锁定无标签（`phase_tag == None`）在线终端到目标阶段标签（拒收异阶段串台覆盖）
    pub fn bind_untagged_terminal_phase_tag_in_workspace(
        &self,
        workspace_id: Uuid,
        agent_name: &str,
        phase_tag: String,
    ) -> Result<bool> {
        let clean_agent = agent_name.trim().trim_start_matches('@');
        let clean_tag = phase_tag.trim().to_string();
        if clean_agent.is_empty() || clean_tag.is_empty() {
            bail!("终端名称或阶段标签不能为空");
        }
        let updated = {
            let mut map = self
                .workspaces
                .lock()
                .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
            let ws_state = map
                .get_mut(&workspace_id)
                .with_context(|| format!("未找到工作区 {workspace_id}"))?;
            let term = ws_state
                .terminals
                .iter()
                .find(|t| t.agent_name == clean_agent && t.is_alive())
                .with_context(|| format!("工作区内未找到在线终端 @{clean_agent}"))?
                .clone();
            match term.phase_tag() {
                None => {
                    term.set_phase_tag(Some(clean_tag));
                    term.set_phase_tag_migrated(true);
                    self.save_terminals_disk(workspace_id, ws_state);
                    true
                }
                Some(existing) if existing.eq_ignore_ascii_case(&clean_tag) => false,
                Some(existing) => {
                    bail!(
                        "终端 @{clean_agent} 已绑定阶段标签 `{existing}`，拒绝串台覆盖为 `{clean_tag}`"
                    );
                }
            }
        };
        if updated {
            self.refresh_workspace_prompt_files(workspace_id);
            self.notify_ui();
        }
        Ok(updated)
    }

    /// 获取工作区实际生效的阶段协同路由（工作区无覆写时回退继承全局 ~/.arbiter/stage_agent_routes.json）
    pub fn effective_stage_agent_routes(&self, ws_id: Uuid) -> StageAgentRoutes {
        let cfg = self.workspace_flow_config(ws_id);
        cfg.stage_agent_routes
            .unwrap_or_else(|| load_global_stage_agent_routes(&self.arbiter_home))
    }

    /// 读取全局默认阶段协同路由（~/.arbiter/stage_agent_routes.json）
    pub fn global_stage_agent_routes(&self) -> StageAgentRoutes {
        load_global_stage_agent_routes(&self.arbiter_home)
    }

    /// 保存全局默认阶段协同路由（~/.arbiter/stage_agent_routes.json）
    pub fn save_global_stage_agent_routes(&self, routes: &StageAgentRoutes) -> Result<()> {
        save_global_stage_agent_routes(&self.arbiter_home, routes)?;
        self.notify_ui();
        Ok(())
    }

    /// 按阶段槽位在工作区内智能解析最佳在线非 Shell 终端（同 phase_tag 最近活跃 → 槽位 provider_id → 其他在线非 Shell）
    pub fn resolve_stage_agent_in_workspace(
        &self,
        ws_id: Uuid,
        slot: StageSlot,
        exclude_agent: Option<&str>,
    ) -> Option<String> {
        let Ok(mut map) = self.workspaces.lock() else {
            return None;
        };
        let ws = map.get_mut(&ws_id)?;
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, ws_id, ws);
        Self::resolve_stage_agent_locked(&self.arbiter_home, ws, &cfg, slot, exclude_agent)
    }

    fn is_compliant_code_review_terminal(
        terminals: &[Arc<ManagedTerminal>],
        agent_name: &str,
        change_key: &str,
        exclude_agent: Option<&str>,
    ) -> bool {
        let exclude_clean = exclude_agent
            .map(|s| s.trim().trim_start_matches('@'))
            .filter(|s| !s.is_empty());
        let target = agent_name.trim().trim_start_matches('@');
        if target.is_empty() || exclude_clean.is_some_and(|ex| ex == target) {
            return false;
        }
        terminals.iter().any(|t| {
            t.is_alive()
                && t.provider_id != "shell"
                && t.has_caller_token()
                && t.agent_name == target
                && is_code_review_phase_tag(t.phase_tag().as_deref(), change_key)
        })
    }

    /// 审批/驳回身份校验：人类保留名与伪造终端名一律拒绝；令牌必须匹配且唯一绑定；
    /// 开启外部审查时还要求合规 `code_review:<skey>` 非 shell 终端且不得为任务作者
    fn authorize_approval(
        &self,
        workspace_id: Uuid,
        task_key: &str,
        caller: ApprovalCaller<'_>,
    ) -> Result<(), String> {
        let (agent, token) = match caller {
            ApprovalCaller::DesktopHuman => return Ok(()),
            ApprovalCaller::IpcTerminal { agent_name, caller_token } => {
                (agent_name.trim().trim_start_matches('@'), caller_token)
            }
        };
        if agent.is_empty() || is_human_actor(agent) {
            return Err("IPC 终端不得使用人类保留名审批，请在看板由人工放行".to_string());
        }
        let cfg = self.workspace_flow_config(workspace_id);
        let skey = active_overlay_key(&cfg);
        let assignee = self
            .flow_get_overlay(workspace_id)
            .tasks
            .iter()
            .find(|t| t.key == task_key)
            .and_then(|t| t.assignee.clone());
        let map = self.workspaces.lock().map_err(|e| format!("Hub 锁异常: {e}"))?;
        let terminals = map
            .get(&workspace_id)
            .map(|ws| ws.terminals.as_slice())
            .unwrap_or_default();
        let Some(term) = terminals.iter().find(|t| t.agent_name == agent && t.is_alive()) else {
            return Err(format!("未找到在线终端 @{agent}，审批被拒绝"));
        };
        let Some(hash) = term.caller_token_hash() else {
            return Err("该终端无审批令牌（升级前拉起），审批被拒绝；请转交带令牌的审查终端或在看板人工放行".to_string());
        };
        if token.is_empty() || compute_sha256_hex(token) != hash {
            return Err("终端令牌校验失败，审批被拒绝".to_string());
        }
        if terminals
            .iter()
            .filter(|t| t.caller_token_hash().as_deref() == Some(hash.as_str()))
            .count()
            != 1
        {
            return Err("终端令牌未唯一绑定，审批被拒绝".to_string());
        }
        if assignee.as_deref().map(|a| a.trim().trim_start_matches('@')) == Some(agent) {
            return Err(format!("@{agent} 是任务 #{task_key} 的作者，不能自审"));
        }
        if cfg.external_code_review
            && !Self::is_compliant_code_review_terminal(terminals, agent, &skey, assignee.as_deref())
        {
            return Err(format!(
                "外部代码审查已开启，仅合规 code_review:{skey} 非 shell 终端可审批"
            ));
        }
        Ok(())
    }

    /// 挑刺上报：按 reporter 校验终端令牌；若存在在途派发，令牌必须属于 `active_critic_dispatch.agent_name`
    fn authorize_critic_reporter(
        &self,
        workspace_id: Uuid,
        reporter: &str,
        caller_token: &str,
    ) -> Result<(), String> {
        let agent = reporter.trim().trim_start_matches('@');
        if agent.is_empty() || is_human_actor(agent) {
            return Err("IPC 终端不得使用人类保留名上报挑刺结论".to_string());
        }
        let map = self.workspaces.lock().map_err(|e| format!("Hub 锁异常: {e}"))?;
        let Some(ws) = map.get(&workspace_id) else {
            return Err("未找到工作区，挑刺结论被拒绝".to_string());
        };
        let terminals = ws.terminals.as_slice();
        let Some(term) = terminals.iter().find(|t| t.agent_name == agent && t.is_alive()) else {
            return Err(format!("未找到在线终端 @{agent}，挑刺结论被拒绝"));
        };
        let Some(hash) = term.caller_token_hash() else {
            return Err("该终端无令牌，挑刺结论被拒绝".to_string());
        };
        if caller_token.is_empty() || compute_sha256_hex(caller_token) != hash {
            return Err("终端令牌校验失败，挑刺结论被拒绝".to_string());
        }
        if terminals
            .iter()
            .filter(|t| t.caller_token_hash().as_deref() == Some(hash.as_str()))
            .count()
            != 1
        {
            return Err("终端令牌未唯一绑定，挑刺结论被拒绝".to_string());
        }
        let cfg = self
            .review_flow_config_locked(workspace_id, ws)
            .map_err(|e| format!("{e:#}"))?;
        let skey = active_overlay_key(&cfg);
        let overlay = ws
            .flow_overlays
            .get(&skey)
            .cloned()
            .unwrap_or_else(|| Self::read_overlay_disk(&self.arbiter_home, workspace_id, &skey));
        if let Some(disp) = overlay.active_critic_dispatch.as_ref() {
            if disp.agent_name != agent {
                return Err(format!(
                    "非本轮指定挑刺终端（期望 @{}），挑刺结论被拒绝",
                    disp.agent_name
                ));
            }
            let Some(critic) = terminals
                .iter()
                .find(|t| t.agent_name == disp.agent_name && t.is_alive())
            else {
                return Err(format!(
                    "未找到在途挑刺终端 @{}，挑刺结论被拒绝",
                    disp.agent_name
                ));
            };
            if critic.caller_token_hash().as_deref() != Some(hash.as_str()) {
                return Err("令牌与在途挑刺终端不一致，挑刺结论被拒绝".to_string());
            }
        }
        Ok(())
    }

    fn resolve_code_review_agent_locked(
        terminals: &[Arc<ManagedTerminal>],
        change_key: &str,
        exclude_agent: Option<&str>,
    ) -> Option<String> {
        let exclude_clean = exclude_agent
            .map(|s| s.trim().trim_start_matches('@'))
            .filter(|s| !s.is_empty());
        terminals
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                t.is_alive()
                    && t.provider_id != "shell"
                    && t.has_caller_token()
                    && exclude_clean.is_none_or(|ex| t.agent_name != ex)
                    && is_code_review_phase_tag(t.phase_tag().as_deref(), change_key)
            })
            .max_by_key(|(idx, t)| (t.last_output_at(), *idx))
            .map(|(_, t)| t.agent_name.clone())
    }

    fn sanitize_overlay_reviewers_locked(
        terminals: &[Arc<ManagedTerminal>],
        external_code_review: bool,
        force_clear_when_disabled: bool,
        change_key: &str,
        overlay: &mut FlowRuntimeOverlay,
    ) -> bool {
        let mut changed = false;
        for t in &mut overlay.tasks {
            if let Some(rev) = t.reviewer.as_deref() {
                let keep = !is_manual_acceptance_task(t)
                    && Self::is_compliant_code_review_terminal(
                        terminals,
                        rev,
                        change_key,
                        t.assignee.as_deref(),
                    )
                    && (external_code_review
                        || (!force_clear_when_disabled
                            && t.status == SwarmTaskStatus::Review
                            && t.review_delivered));
                if !keep {
                    t.reviewer = None;
                    t.clear_review_dispatch();
                    changed = true;
                }
            }
            if t.reviewer.is_none() && t.review_delivered {
                t.reviewer = None;
                t.clear_review_dispatch();
                changed = true;
            }
        }
        changed
    }

    pub fn resolve_code_review_agent(
        &self,
        workspace_id: Uuid,
        change_key: &str,
        exclude_agent: Option<&str>,
    ) -> Option<String> {
        let map = self.workspaces.lock().ok()?;
        let ws = map.get(&workspace_id)?;
        Self::resolve_code_review_agent_locked(&ws.terminals, change_key, exclude_agent)
    }

    fn resolve_stage_agent_locked(
        _arbiter_home: &Path,
        ws: &WorkspaceSwarmState,
        _cfg: &WorkspaceFlowConfig,
        slot: StageSlot,
        exclude_agent: Option<&str>,
    ) -> Option<String> {
        let exclude_clean = exclude_agent
            .map(|s| s.trim().trim_start_matches('@'))
            .filter(|s| !s.is_empty());
        // 严格阶段标签隔离：仅匹配显式带有同阶段 phase_tag 的在线非 shell 终端，绝不回退抓自由聊天或异阶段会话
        ws.terminals
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                t.is_alive()
                    && t.provider_id != "shell"
                    && exclude_clean.is_none_or(|ex| t.agent_name != ex)
                    && t.phase_tag()
                        .as_deref()
                        .and_then(StageSlot::from_tag)
                        == Some(slot)
            })
            .max_by_key(|(idx, t)| (t.last_output_at(), *idx))
            .map(|(_, t)| t.agent_name.clone())
    }

    pub fn refresh_flow_from_tasks_file(&self, workspace_id: Uuid) {
        let cfg = self.workspace_flow_config(workspace_id);
        let seq_before_read = self.workspace_spec_seq(workspace_id);
        if let Some(parsed) = self.parse_all_workspace_tasks(workspace_id, &cfg) {
            let _ = self.sync_and_get_flow_tasks_if_ws_seq(
                workspace_id,
                Some(&parsed),
                seq_before_read,
            );
        }
    }

    pub fn sync_and_get_flow_tasks(
        &self,
        workspace_id: Uuid,
        md_tasks: Option<&[OpenSpecTaskItem]>,
    ) -> Vec<FlowTask> {
        self.sync_and_get_flow_tasks_inner(workspace_id, md_tasks, None, None)
            .0
    }

    pub fn sync_and_get_flow_tasks_if_seq(
        &self,
        workspace_id: Uuid,
        md_tasks: Option<&[OpenSpecTaskItem]>,
        expected_spec_seq: u64,
    ) -> (Vec<FlowTask>, bool) {
        self.sync_and_get_flow_tasks_inner(workspace_id, md_tasks, Some(expected_spec_seq), None)
    }

    pub fn sync_and_get_flow_tasks_if_ws_seq(
        &self,
        workspace_id: Uuid,
        md_tasks: Option<&[OpenSpecTaskItem]>,
        expected_ws_seq: u64,
    ) -> (Vec<FlowTask>, bool) {
        self.sync_and_get_flow_tasks_inner(workspace_id, md_tasks, None, Some(expected_ws_seq))
    }

    #[allow(clippy::too_many_arguments)]
    fn enqueue_or_deliver_intercepted_reviews_locked(
        &self,
        workspace_id: Uuid,
        ws: &mut WorkspaceSwarmState,
        cfg: &WorkspaceFlowConfig,
        skey: &str,
        intercepted_keys: &[String],
        dispatch_ids: &HashMap<String, (String, Option<String>)>,
        biz_repos: &[(String, PathBuf)],
    ) -> Vec<PendingCodeReviewRequest> {
        if !cfg.external_code_review || intercepted_keys.is_empty() {
            return Vec::new();
        }
        let git_dirs = merge_handoff_git_dirs(biz_repos, ws);
        let targets = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, skey);
            intercepted_keys.iter()
                .filter_map(|key| overlay.tasks.iter().find(|task| task.key == *key))
                .filter(|task| task.status == SwarmTaskStatus::Review
                    && !is_manual_acceptance_task(task)
                    && !task.review_delivered
                    && !task.escalated
                    && !matches!(
                        task.review_dispatch_state,
                        ReviewDispatchState::Queued | ReviewDispatchState::InFlight
                    )
                    && !task.assignee.as_deref().is_some_and(is_human_actor))
                .cloned().collect::<Vec<_>>()
        };
        let mut queued_spawn_reqs = Vec::new();
        for task in targets {
            let key = &task.key;
            let Some((did, preferred)) = dispatch_ids.get(key) else {
                continue;
            };
            let actor = task.assignee.as_deref().map(|a| a.trim().trim_start_matches('@'))
                .filter(|s| !s.is_empty()).unwrap_or("tasks.md");
            if ws.circuit_broken || ws.auto_hop_count >= MAX_AUTO_HOPS {
                Self::trigger_circuit_break_locked(
                    &self.arbiter_home, &self.pending_code_reviews, workspace_id, ws,
                    "自动接力跳数已触发熔断，拦截入审未自动投递",
                );
                Self::mark_review_dispatch_failed_locked(
                    &self.arbiter_home, workspace_id, ws, skey, key, None, None,
                    "自动接力跳数已触发熔断，未自动投递审查包", true, false,
                );
                continue;
            }
            let assignee = task.assignee.as_deref();
            let preferred = preferred.as_deref().filter(|rev| {
                Self::is_compliant_code_review_terminal(&ws.terminals, rev, skey, assignee)
            });
            let target = preferred.map(str::to_string)
                .or_else(|| Self::resolve_code_review_agent_locked(&ws.terminals, skey, assignee));
            // 先落盘 Queued 再入队：失败则标 Failed 且不入队
            let queued_persisted = {
                let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, skey);
                let Some(t) = overlay.tasks.iter_mut().find(|t| t.key == *key) else {
                    continue;
                };
                t.review_dispatch_state = ReviewDispatchState::Queued;
                t.active_review_dispatch_id = Some(did.clone());
                t.review_dispatch_actor = Some(actor.to_string());
                let snap = overlay.clone();
                match Self::write_overlay_disk(&self.arbiter_home, workspace_id, skey, &snap) {
                    Ok(()) => true,
                    Err(e) => {
                        eprintln!("[arbiter-swarm] 任务 #{key} 拦截入审派发状态写盘失败: {e:#}");
                        if let Some(t) = overlay.tasks.iter_mut().find(|t| t.key == *key) {
                            t.review_dispatch_state = ReviewDispatchState::Failed;
                            t.review_dispatch_note = format!("{e:#}");
                        }
                        false
                    }
                }
            };
            if !queued_persisted {
                continue;
            }
            let handoff_path = write_handoff_packet(
                &self.arbiter_home,
                workspace_id,
                &format!("submit-{}-r{}", sanitize_key(key), task.review_rounds + 1),
                &format!("提交审查 · #{} {}", task.key, task.title),
                cfg,
                &task,
                &git_dirs,
                &format!(
                    "触发来源: tasks.md 勾选拦截\n提交人: @{actor}\n说明: {}",
                    if task.note.is_empty() {
                        "检测到 tasks.md 已勾选"
                    } else {
                        &task.note
                    }
                ),
            );
            let handoff_hint = handoff_path
                .as_ref()
                .map(|p| format!("\n结构化交接包: `{}`", p.display()))
                .unwrap_or_default();
            let spec_hint = match (cfg.spec_root.as_ref(), cfg.active_change.as_deref()) {
                (Some(r), Some(c)) if cfg.mode != FlowMode::Scratch => format!(
                    "\n参考规范: `{}`",
                    r.join("openspec").join("changes").join(c).display()
                ),
                _ => String::new(),
            };
            let review_msg = format!(
                "[Spec 任务待审查 · #{key}] {}\n来自 @{actor}（tasks.md 已勾选拦截进入审查）：{}{spec_hint}{handoff_hint}\n请审阅改动与交接包：\n- 通过: `arbiter-ctl spec approve {key} \"审查通过说明\"`\n- 打回: `arbiter-ctl spec reject {key} \"具体修改意见\" [--finding file:line:msg]`",
                task.title,
                if task.note.is_empty() {
                    "已完成实现"
                } else {
                    &task.note
                }
            );
            if let Some(rev) = target {
                if let Err(e) = self.commit_review_delivery_locked(
                    workspace_id,
                    ws,
                    skey,
                    key,
                    &rev,
                    actor,
                    review_msg,
                    true,
                    preferred.is_none().then_some(StageSlot::Critic),
                ) {
                    Self::mark_review_dispatch_failed_locked(
                        &self.arbiter_home,
                        workspace_id,
                        ws,
                        skey,
                        key,
                        Some(did.as_str()),
                        None,
                        &format!("{e:#}"),
                        true,
                        false,
                    );
                }
            } else {
                queued_spawn_reqs.push(PendingCodeReviewRequest {
                    workspace_id,
                    change_key: skey.to_string(),
                    task_key: key.clone(),
                    actor: actor.to_string(),
                    review_msg,
                    review_dispatch_id: did.clone(),
                    expected_revision: task.revision,
                    expected_review_rounds: task.review_rounds,
                    is_auto: true,
                });
            }
        }
        queued_spawn_reqs
    }

    fn sync_and_get_flow_tasks_inner(
        &self,
        workspace_id: Uuid,
        md_tasks: Option<&[OpenSpecTaskItem]>,
        expected_spec_seq: Option<u64>,
        expected_ws_seq: Option<u64>,
    ) -> (Vec<FlowTask>, bool) {
        let biz_repos = self.prelock_business_repos(workspace_id);
        let Ok(mut map) = self.workspaces.lock() else {
            return (Vec::new(), false);
        };
        let ws = map.entry(workspace_id).or_default();
        let seq_matched = expected_spec_seq
            .is_none_or(|expected| self.spec_change_seq.load(Ordering::Acquire) == expected)
            && expected_ws_seq.is_none_or(|expected| ws.spec_seq == expected);
        let effective_md_tasks = if seq_matched { md_tasks } else { None };
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let current_rev = cfg.revision.max(1);
        let mut dispatch_ids = HashMap::new();
        let (intercepted_keys, intercepted_pairs, revert_pairs, tasks_out, state_changed) = {
            let terminals = &ws.terminals;
            let default_rev = cfg
                .external_code_review
                .then(|| Self::resolve_code_review_agent_locked(terminals, &skey, None))
                .flatten();
            let overlay = ws
                .flow_overlays
                .entry(skey.clone())
                .or_insert_with(|| Self::load_overlay_disk(&self.arbiter_home, workspace_id, &skey));
            let cleaned = Self::sanitize_overlay_reviewers_locked(
                terminals,
                cfg.external_code_review,
                false,
                &skey,
                overlay,
            );
            let outcome = if let Some(items) = effective_md_tasks {
                merge_openspec_tasks_with_review_reservation(
                    items,
                    overlay,
                    default_rev.as_deref(),
                    current_rev,
                    cfg.external_code_review,
                    |key, preferred| {
                        dispatch_ids.insert(
                            key.to_string(),
                            (Uuid::new_v4().to_string(), preferred.map(str::to_string)),
                        );
                        true
                    },
                )
            } else {
                MergeTasksOutcome::default()
            };
            let lookup_pairs = |keys: &[String]| -> Vec<(String, String)> {
                keys.iter()
                    .filter_map(|k| {
                        overlay
                            .tasks
                            .iter()
                            .find(|t| t.key == *k)
                            .map(|t| (t.key.clone(), t.title.clone()))
                    })
                    .collect()
            };
            let intercepted_pairs = lookup_pairs(&outcome.newly_intercepted);
            let revert_pairs = lookup_pairs(&outcome.revert_done_keys);
            let changed = cleaned || outcome.changed || !outcome.revert_done_keys.is_empty();
            if changed {
                let snap = overlay.clone();
                Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
            }
            (
                outcome.newly_intercepted,
                intercepted_pairs,
                revert_pairs,
                overlay.tasks.clone(),
                changed,
            )
        };
        if !intercepted_pairs.is_empty() {
            let now = now_unix_ts();
            for (k, title) in &intercepted_pairs {
                Self::append_timeline_disk(
                    &self.arbiter_home,
                    &mut ws.timeline,
                    TimelineEvent {
                        timestamp: now,
                        workspace_id,
                        from: "tasks.md".to_string(),
                        to: "board".to_string(),
                        from_label: Some("tasks.md".to_string()),
                        to_label: Some("看板审查区".to_string()),
                        kind: "md_checked_pending_review".to_string(),
                        summary: format!("#{k} {title} 检测到 tasks.md 已勾选，等待独立审查确认"),
                    },
                );
            }
        }
        let queued_reviews = if cfg.external_code_review && !intercepted_keys.is_empty() {
            self.enqueue_or_deliver_intercepted_reviews_locked(
                workspace_id,
                ws,
                &cfg,
                &skey,
                &intercepted_keys,
                &dispatch_ids,
                &biz_repos,
            )
        } else {
            Vec::new()
        };
        let tasks_out = if !intercepted_keys.is_empty() {
            Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey)
                .tasks
                .clone()
        } else {
            tasks_out
        };
        if state_changed || !queued_reviews.is_empty() {
            ws.spec_seq = ws.spec_seq.wrapping_add(1);
            self.spec_change_seq.fetch_add(1, Ordering::Release);
        }
        let pushed_reviews = !queued_reviews.is_empty();
        for req in queued_reviews {
            self.push_pending_code_review(req);
        }
        drop(map);
        if !revert_pairs.is_empty() {
            let tasks_paths = self.resolve_workspace_tasks_paths(workspace_id, &cfg);
            for (k, title) in &revert_pairs {
                update_workspace_task_done_state(&tasks_paths, k, title, false);
            }
        }
        if pushed_reviews || !intercepted_pairs.is_empty() || !revert_pairs.is_empty() {
            self.notify_ui();
        }
        (tasks_out, seq_matched)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn flow_add_task(
        &self,
        workspace_id: Uuid,
        group: Option<&str>,
        title: String,
        assignee: Option<String>,
        reviewer: Option<String>,
        depends_on: Vec<String>,
        actor: &str,
    ) -> Result<FlowTask> {
        let _ = self.upgrade_legacy_design_baseline_if_unmodified(workspace_id);
        let clean_title = title.trim().to_string();
        if clean_title.is_empty() {
            bail!("任务内容不能为空");
        }
        let clean_group = group
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("待办任务")
            .to_string();
        let cfg = self.workspace_flow_config(workspace_id);
        let (biz_repos, chg_id) = self.workspace_business_repos(workspace_id, &cfg);
        let tasks_path_opt = if cfg.mode != FlowMode::Scratch
            && let Some(chg) = cfg
                .active_change
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            && let Some((_, first_repo)) = biz_repos.first()
        {
            Some(resolve_subrepo_change_dir(first_repo, chg, chg_id.as_deref()).join("tasks.md"))
        } else {
            active_tasks_path(&cfg)
        };

        // 若绑定 OpenSpec Change，先写入 tasks.md（保持单一事实源）
        let appended_md = if let Some(tp) = &tasks_path_opt {
            if let Some(parent) = tp.parent() {
                let _ = fs::create_dir_all(parent);
            }
            Some(append_openspec_task(tp, &clean_group, &clean_title)?)
        } else {
            None
        };

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let resolved_assignee = assignee
            .map(|s| s.trim().trim_start_matches('@').to_string())
            .filter(|s| !s.is_empty());
        let is_manual = clean_title.contains("[人工验收]") || clean_group.contains("[人工验收]");
        let resolved_rev = if is_manual {
            None
        } else {
            reviewer
                .map(|s| s.trim().trim_start_matches('@').to_string())
                .filter(|s| {
                    !s.is_empty()
                        && resolved_assignee.as_deref() != Some(s.as_str())
                        && Self::is_compliant_code_review_terminal(
                            &ws.terminals,
                            s,
                            &skey,
                            resolved_assignee.as_deref(),
                        )
                })
                .or_else(|| {
                    cfg.external_code_review
                        .then(|| {
                            Self::resolve_code_review_agent_locked(
                                &ws.terminals,
                                &skey,
                                resolved_assignee.as_deref(),
                            )
                        })
                        .flatten()
                })
        };

        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let now = now_unix_ts();
        let key = if let Some(md) = appended_md {
            md.task_key
        } else {
            let num = overlay.next_scratch_id.max(1);
            overlay.next_scratch_id = num + 1;
            format!("S-{num}")
        };
        let mut task = FlowTask {
            key,
            group: clean_group,
            title: clean_title,
            status: SwarmTaskStatus::Todo,
            assignee: resolved_assignee,
            reviewer: resolved_rev,
            depends_on,
            note: String::new(),
            review_rounds: 0,
            updated_at: now,
            history: vec![FlowTaskEvent {
                timestamp: now,
                actor: actor.trim().trim_start_matches('@').to_string(),
                kind: "created".to_string(),
                note: "新建任务".to_string(),
            }],
            stop_hook_hint: false,
            revision: cfg.revision.max(1),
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
        if is_manual_acceptance_task(&task) {
            task.reviewer = None;
            if task.assignee.as_deref().is_some_and(|a| !is_human_actor(a)) {
                task.assignee = None;
            }
        }
        overlay.tasks.push(task.clone());
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(task)
    }

    pub fn flow_edit_task(
        &self,
        workspace_id: Uuid,
        key: &str,
        new_title: String,
    ) -> Result<FlowTask> {
        let clean = new_title.trim().to_string();
        if clean.is_empty() {
            bail!("任务内容不能为空");
        }
        let cfg = self.workspace_flow_config(workspace_id);
        let tasks_paths = self.resolve_workspace_tasks_paths(workspace_id, &cfg);

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let skey = active_overlay_key(&cfg);
        let mut snapshot = ws
            .flow_overlays
            .get(&skey)
            .cloned()
            .unwrap_or_else(|| Self::read_overlay_disk(&self.arbiter_home, workspace_id, &skey));
        let mut matches = snapshot
            .tasks
            .iter()
            .enumerate()
            .filter(|(_, task)| task.key == key);
        let (index, task) = matches
            .next()
            .with_context(|| format!("未找到任务 #{key}"))?;
        if matches.next().is_some() {
            bail!("任务 #{key} 的任务键有歧义，请刷新后重试");
        }
        let mut edited = task.clone();
        if edited.title == clean {
            return Ok(edited);
        }

        let prepared_edit = if tasks_paths.is_empty() {
            None
        } else {
            let (path, sub_key, repo) = select_task_file_and_key(&tasks_paths, key);
            let path = path.with_context(|| format!("未能唯一定位任务 #{key} 的 tasks.md"))?;
            let group = if let Some(repo) = &repo {
                if tasks_paths.iter().filter(|(name, _)| name == repo).count() != 1 {
                    bail!("任务 #{key} 的仓库绑定有歧义，请刷新后重试");
                }
                edited
                    .group
                    .strip_prefix(&format!("[{repo}] "))
                    .with_context(|| format!("任务 #{key} 的分组不匹配仓库绑定"))?
            } else {
                &edited.group
            };
            let (item, contents) = arbiter_plugin::openspec::prepare_openspec_task_edit(
                path, sub_key, &edited.title, group, &clean,
            )?;
            let next_key = match repo {
                Some(repo) => format!("{repo}:{}", item.task_key),
                None => item.task_key,
            };
            if snapshot
                .tasks
                .iter()
                .enumerate()
                .any(|(i, task)| i != index && task.key == next_key)
            {
                bail!("编辑会使任务键产生歧义，请保留原编号，或使用不改变其他任务身份的编号");
            }
            Some((path, contents, next_key, item.text))
        };
        let now = now_unix_ts();
        let had_delivery = edited.review_dispatch_state != ReviewDispatchState::Idle
            || edited.review_delivered
            || edited.active_review_dispatch_id.is_some();
        if had_delivery {
            if !ws.flow_overlays.contains_key(&skey) {
                ws.flow_overlays.insert(skey.clone(), snapshot.clone());
            }
            if Self::cancel_pending_code_reviews_locked(
                &self.arbiter_home,
                &self.pending_code_reviews,
                workspace_id,
                ws,
                CancelScope::TaskInvalidated {
                    change_key: skey.clone(),
                    task_key: key.to_string(),
                },
                "任务内容已变更，取消旧审查投递",
            ) {
                Self::save_inboxes_disk_locked(&self.arbiter_home, workspace_id, ws);
            }
            edited.reviewer = None;
            edited.clear_review_dispatch();
            edited.updated_at = now;
            edited.history.push(FlowTaskEvent {
                timestamp: now,
                actor: "user".to_string(),
                kind: "review_dispatch_invalidated".to_string(),
                note: "编辑任务使旧审查投递失效，请重新派发或在桌面端人工拍板".to_string(),
            });
        }
        let file_backed = prepared_edit.is_some();
        let mut state_changed = had_delivery && file_backed;
        if state_changed {
            // 先持久化旧轮次失效，清单更新后即使任务快照写失败，重启也无法接受旧结论。
            snapshot.tasks[index] = edited.clone();
            Self::write_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snapshot)?;
            ws.flow_overlays.insert(skey.clone(), snapshot.clone());
        }
        let result = (|| {
            if let Some((path, contents, next_key, title)) = prepared_edit {
                arbiter_workspace::atomic_write_bytes(path, contents.as_bytes(), false)
                    .with_context(|| format!("写入 tasks.md 失败: {}", path.display()))?;
                edited.title = title;
                edited.key = next_key;
            } else {
                edited.title = clean;
            }
            edited.updated_at = now;
            snapshot.tasks[index] = edited.clone();
            let persisted =
                Self::write_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snapshot);
            if persisted.is_ok() || file_backed {
                ws.flow_overlays.insert(skey.clone(), snapshot);
                state_changed = true;
            }
            persisted.map(|()| edited)
        })();

        if state_changed {
            self.mark_workspace_spec_dirty_locked(workspace_id, ws);
            drop(map);
            self.notify_ui();
        }
        result
    }

    pub fn flow_delete_task(&self, workspace_id: Uuid, key: &str) -> Result<()> {
        let _ = self.upgrade_legacy_design_baseline_if_unmodified(workspace_id);
        let cfg = self.workspace_flow_config(workspace_id);
        let tasks_paths = self.resolve_workspace_tasks_paths(workspace_id, &cfg);

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let skey = active_overlay_key(&cfg);
        let old_title = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            overlay
                .tasks
                .iter()
                .find(|t| t.key == key)
                .map(|t| t.title.clone())
        };
        if let Some(title) = old_title.as_deref()
            && !tasks_paths.is_empty()
        {
            let (target_opt, sub_key, _) = select_task_file_and_key(&tasks_paths, key);
            if let Some(tp) = target_opt
                && tp.is_file()
            {
                let _ = delete_openspec_task_by_key(tp, sub_key, title);
            } else {
                for (_, tp) in &tasks_paths {
                    if tp.is_file() && delete_openspec_task_by_key(tp, sub_key, title).is_ok() {
                        break;
                    }
                }
            }
        }
        Self::cancel_pending_code_reviews_locked(
            &self.arbiter_home,
            &self.pending_code_reviews,
            workspace_id,
            ws,
            CancelScope::TaskInvalidated {
                change_key: skey.clone(),
                task_key: key.to_string(),
            },
            "任务已删除",
        );
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        overlay.tasks.retain(|t| t.key != key);
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(())
    }

    pub fn flow_update_task_meta(
        &self,
        workspace_id: Uuid,
        key: &str,
        assignee: Option<String>,
        reviewer: Option<String>,
        depends_on: Option<Vec<String>>,
    ) -> Result<FlowTask> {
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let (task_idx, orig_assignee, is_manual) = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let idx = overlay
                .tasks
                .iter()
                .position(|t| t.key == key)
                .with_context(|| format!("未找到任务 #{key}"))?;
            let t = &overlay.tasks[idx];
            (idx, t.assignee.clone(), is_manual_acceptance_task(t))
        };

        let next_assignee: Option<Option<String>> = assignee.map(|s| {
            let clean = s.trim().trim_start_matches('@').to_string();
            (!clean.is_empty()).then_some(clean)
        });
        let effective_assignee_owned: Option<String> = match &next_assignee {
            Some(opt) => opt.clone(),
            None => orig_assignee
                .as_deref()
                .map(|s| s.trim().trim_start_matches('@').to_string())
                .filter(|s| !s.is_empty()),
        };
        let effective_assignee = effective_assignee_owned.as_deref();

        let next_reviewer: Option<Option<String>> = match reviewer {
            None => None,
            Some(raw) => {
                let clean_rev = raw.trim().trim_start_matches('@').to_string();
                if clean_rev.is_empty() {
                    Some(None)
                } else {
                    if !cfg.external_code_review {
                        bail!("未开启外部代码交叉互审，不能指定独立代码审查人");
                    }
                    if is_manual {
                        bail!("人工验收任务不支持指定独立代码审查人");
                    }
                    if effective_assignee == Some(clean_rev.as_str()) {
                        bail!("代码审查人不能与任务执行者 @{clean_rev} 相同");
                    }
                    if !Self::is_compliant_code_review_terminal(
                        &ws.terminals,
                        &clean_rev,
                        &skey,
                        effective_assignee,
                    ) {
                        bail!(
                            "目标审查终端 @{clean_rev} 不在线或不匹配当前变更标签 {skey}"
                        );
                    }
                    Some(Some(clean_rev))
                }
            }
        };

        // 先改字段并结束借用，再按仍在任务上的轮次令牌撤包，最后才 clear。
        let reviewer_changed = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let task = &mut overlay.tasks[task_idx];
            let prev_reviewer = task.reviewer.clone();
            if let Some(next_a) = next_assignee {
                task.assignee = next_a;
            }
            if let Some(next_r) = next_reviewer {
                task.reviewer = next_r;
            } else {
                let cur_a = task
                    .assignee
                    .as_deref()
                    .map(|s| s.trim().trim_start_matches('@'))
                    .filter(|s| !s.is_empty());
                let cur_r = task
                    .reviewer
                    .as_deref()
                    .map(|s| s.trim().trim_start_matches('@'))
                    .filter(|s| !s.is_empty());
                if let (Some(a), Some(r)) = (cur_a, cur_r)
                    && a == r
                {
                    task.reviewer = None;
                }
            }
            if let Some(deps) = depends_on {
                task.depends_on = deps.into_iter().filter(|d| d != key).collect();
            }
            task.updated_at = now_unix_ts();
            task.reviewer != prev_reviewer
        };
        if reviewer_changed
            && Self::cancel_pending_code_reviews_locked(
                &self.arbiter_home,
                &self.pending_code_reviews,
                workspace_id,
                ws,
                CancelScope::TaskInvalidated {
                    change_key: skey.clone(),
                    task_key: key.to_string(),
                },
                "任务审查人已变更",
            )
        {
            Self::save_inboxes_disk_locked(&self.arbiter_home, workspace_id, ws);
        }
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let task = &mut overlay.tasks[task_idx];
        if reviewer_changed {
            task.clear_review_dispatch();
        }
        let cloned = task.clone();
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(cloned)
    }

    pub fn flow_clear_stop_hint(&self, workspace_id: Uuid, key: &str) -> bool {
        let mut cleared = false;
        if let Ok(mut map) = self.workspaces.lock()
            && let Some(ws) = map.get_mut(&workspace_id)
        {
            let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
            let skey = active_overlay_key(&cfg);
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            if let Some(t) = overlay.tasks.iter_mut().find(|t| t.key == key)
                && t.stop_hook_hint
            {
                t.stop_hook_hint = false;
                let snap = overlay.clone();
                Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
                cleared = true;
            }
        }
        if cleared {
            self.notify_ui();
        }
        cleared
    }

    pub fn flow_dispatch_task(
        &self,
        workspace_id: Uuid,
        key: &str,
        actor: &str,
        explicit_assignee: Option<String>,
    ) -> Result<FlowTask> {
        self.flow_dispatch_task_with_pre_compact(
            workspace_id,
            key,
            actor,
            explicit_assignee,
            None,
        )
    }

    /// 派发任务至实现终端（支持复用空闲终端前按阶段槽位触发预紧缩）
    pub fn flow_dispatch_task_with_pre_compact(
        &self,
        workspace_id: Uuid,
        key: &str,
        actor: &str,
        explicit_assignee: Option<String>,
        pre_compact_slot: Option<StageSlot>,
    ) -> Result<FlowTask> {
        let prompt_dir = self
            .arbiter_home
            .join("workspaces")
            .join(workspace_id.to_string())
            .join("prompts");
        let biz_repos = self.prelock_business_repos(workspace_id);

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map
            .get_mut(&workspace_id)
            .with_context(|| format!("工作区 {workspace_id} 尚无活跃终端"))?;
        let base_heads = collect_base_heads_locked(&biz_repos, ws);
        let result = self.dispatch_task_locked(
            &prompt_dir,
            workspace_id,
            ws,
            key,
            actor,
            explicit_assignee,
            &base_heads,
            pre_compact_slot,
        )?;
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(result)
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_task_locked(
        &self,
        prompt_dir: &PathBuf,
        workspace_id: Uuid,
        ws: &mut WorkspaceSwarmState,
        key: &str,
        actor: &str,
        explicit_assignee: Option<String>,
        base_heads: &HashMap<String, String>,
        pre_compact_slot: Option<StageSlot>,
    ) -> Result<FlowTask> {
        let arbiter_home = &self.arbiter_home;
        let cfg = Self::ensure_flow_config_locked(arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let has_alive = ws.terminals.iter().any(|t| t.is_alive());
        if !has_alive {
            bail!("当前工作区暂无在线终端");
        }

        let actor_clean = actor.trim().trim_start_matches('@');
        let actor_exclude = (!is_human_actor(actor_clean)).then_some(actor_clean);

        let (task_group, task_title, task_rev, resolved_target, resolved_via_stage_reuse) = {
            let (task_group, task_title, task_assignee, task_reviewer, is_manual) = {
                let overlay = Self::ensure_overlay_locked(arbiter_home, workspace_id, ws, &skey);
                let snapshot_tasks = overlay.tasks.clone();
                let task = overlay
                    .tasks
                    .iter()
                    .find(|t| t.key == key)
                    .with_context(|| format!("未找到任务 #{key}"))?;
                if is_manual_acceptance_task(task) {
                    bail!("任务 #{key} 为人工验收任务，不能派发给 AI 终端");
                }
                if is_task_blocked(task, &snapshot_tasks) {
                    bail!("任务 #{key} 存在未完成的前置依赖，无法派发");
                }
                if let Some(msg) = Self::bug_dispatch_block(&overlay.bugs, &snapshot_tasks, key) {
                    bail!("{msg}");
                }
                (
                    task.group.clone(),
                    task.title.clone(),
                    task.assignee.clone(),
                    task.reviewer.clone(),
                    is_manual_acceptance_task(task),
                )
            };
            let sanitize_ai_assignee = |raw: Option<String>| {
                raw.map(|s| s.trim().trim_start_matches('@').to_string())
                    .filter(|s| !s.is_empty() && !is_human_actor(s))
            };
            let mut resolved_via_stage_reuse = false;
            let target = sanitize_ai_assignee(explicit_assignee)
                .or_else(|| {
                    sanitize_ai_assignee(task_assignee).filter(|name| {
                        ws.terminals.iter().any(|t| {
                            t.is_alive() && t.provider_id != "shell" && t.agent_name == *name
                        })
                    })
                })
                .or_else(|| {
                    resolved_via_stage_reuse = true;
                    Self::resolve_stage_agent_locked(
                        arbiter_home,
                        ws,
                        &cfg,
                        StageSlot::Implement,
                        actor_exclude,
                    )
                })
                .context("未找到可用的实现终端")?;
            let rev = if cfg.external_code_review && !is_manual {
                task_reviewer
                    .filter(|r| {
                        Self::is_compliant_code_review_terminal(
                            &ws.terminals,
                            r,
                            &skey,
                            Some(&target),
                        )
                    })
                    .or_else(|| {
                        Self::resolve_code_review_agent_locked(&ws.terminals, &skey, Some(&target))
                    })
            } else {
                None
            };
            (
                task_group,
                task_title,
                rev,
                target,
                resolved_via_stage_reuse,
            )
        };

        let (spec_root, active_chg) = if cfg.mode == FlowMode::Scratch {
            (None, None)
        } else {
            (cfg.spec_root.as_deref(), cfg.active_change.as_deref())
        };
        let (_, mut msg) = prepare_openspec_task_dispatch(
            spec_root,
            active_chg,
            key,
            &task_group,
            &task_title,
            task_rev.as_deref(),
            prompt_dir,
        )?;
        let fix_bug_id = Self::ensure_overlay_locked(arbiter_home, workspace_id, ws, &skey)
            .bugs
            .iter()
            .find(|b| b.fix_task_key.as_deref() == Some(key))
            .map(|b| b.id);
        if fix_bug_id.is_some() || task_title.starts_with("[Bug]") {
            msg.push_str(&arbiter_plugin::openspec_bug_fix_escalate_clause(fix_bug_id));
        }

        let effective_pre_compact = pre_compact_slot.or_else(|| {
            if !resolved_via_stage_reuse {
                return None;
            }
            let effective_routes = cfg
                .stage_agent_routes
                .clone()
                .unwrap_or_else(|| crate::flow::load_global_stage_agent_routes(arbiter_home));
            (effective_routes.slot(StageSlot::Implement).session_policy
                == crate::flow::StageSessionPolicy::ReusePhase)
                .then_some(StageSlot::Implement)
        });
        let is_human = is_human_actor(actor);
        if is_human {
            Self::reset_auto_hop_locked(arbiter_home, workspace_id, ws);
        }
        self.deliver_or_enqueue_with_meta_locked(
            workspace_id,
            ws,
            &resolved_target,
            actor,
            msg,
            "task_assign",
            !is_human,
            None,
            effective_pre_compact,
        )?;

        let now = now_unix_ts();
        let overlay = Self::ensure_overlay_locked(arbiter_home, workspace_id, ws, &skey);
        let task = overlay
            .tasks
            .iter_mut()
            .find(|t| t.key == key)
            .with_context(|| format!("未找到任务 #{key}"))?;
        task.status = SwarmTaskStatus::Doing;
        task.assignee = Some(resolved_target.clone());
        task.reviewer = task_rev;
        task.clear_review_dispatch();
        task.stop_hook_hint = false;
        if task.base_head_commits.is_empty() && !base_heads.is_empty() {
            task.base_head_commits = base_heads.clone();
        }
        task.updated_at = now;
        task.history.push(FlowTaskEvent {
            timestamp: now,
            actor: actor.trim().trim_start_matches('@').to_string(),
            kind: "dispatched".to_string(),
            note: format!("派发给 @{resolved_target}"),
        });
        let cloned = task.clone();
        let snap = overlay.clone();
        Self::save_overlay_disk(arbiter_home, workspace_id, &skey, &snap);
        Ok(cloned)
    }

    pub fn flow_dispatch_group(
        &self,
        workspace_id: Uuid,
        group: &str,
        target_agent: &str,
        actor: &str,
    ) -> Result<usize> {
        let clean_target = target_agent.trim().trim_start_matches('@').to_string();
        if clean_target.is_empty() {
            bail!("目标终端不能为空");
        }
        let biz_repos = self.prelock_business_repos(workspace_id);
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map
            .get_mut(&workspace_id)
            .with_context(|| format!("工作区 {workspace_id} 尚无活跃终端"))?;
        let base_heads = collect_base_heads_locked(&biz_repos, ws);
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let snapshot_tasks = overlay.tasks.clone();
        let ready_keys: Vec<(String, String)> = overlay
            .tasks
            .iter()
            .filter(|t| {
                t.group == group
                    && t.status == SwarmTaskStatus::Todo
                    && !is_manual_acceptance_task(t)
                    && !is_task_blocked(t, &snapshot_tasks)
            })
            .map(|t| (t.key.clone(), t.title.clone()))
            .collect();
        if ready_keys.is_empty() {
            bail!("分组「{group}」暂无未阻塞的待办任务");
        }

        let now = now_unix_ts();
        let key_set: HashSet<String> = ready_keys.iter().map(|(k, _)| k.clone()).collect();
        for t in &mut overlay.tasks {
            if key_set.contains(&t.key) {
                t.status = SwarmTaskStatus::Doing;
                t.assignee = Some(clean_target.clone());
                t.stop_hook_hint = false;
                if t.base_head_commits.is_empty() && !base_heads.is_empty() {
                    t.base_head_commits = base_heads.clone();
                }
                t.updated_at = now;
                t.history.push(FlowTaskEvent {
                    timestamp: now,
                    actor: actor.trim().trim_start_matches('@').to_string(),
                    kind: "group_dispatched".to_string(),
                    note: format!("整组派发给 @{clean_target}"),
                });
            }
        }
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);

        let lines: Vec<String> = ready_keys
            .iter()
            .map(|(k, title)| format!("- [{k}] {title}"))
            .collect();
        let spec_hint = match (cfg.spec_root.as_ref(), cfg.active_change.as_deref()) {
            (Some(r), Some(c)) if cfg.mode != FlowMode::Scratch => format!(
                "\n规范目录: `{}`",
                r.join("openspec").join("changes").join(c).display()
            ),
            _ => String::new(),
        };
        let msg = format!(
            "[分组并行实施 · 分组: {group}]{spec_hint}\n> **规则优先级声明**：用户全局规则与仓库规则优先级高于 Arbiter 内置流程模板；未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试。\n请依次完成以下 {} 项任务：\n{}\n每完成一项请执行编译与静态校验，并执行 `arbiter-ctl spec submit <task-key> \"摘要\"` 提交审查。",
            ready_keys.len(),
            lines.join("\n")
        );
        let is_human = is_human_actor(actor);
        if is_human {
            Self::reset_auto_hop_locked(&self.arbiter_home, workspace_id, ws);
        }
        Self::deliver_or_enqueue_locked(&self.arbiter_home,
            workspace_id,
            ws,
            &clean_target,
            actor,
            msg,
            "group_assign",
            !is_human,
        )?;
        let count = ready_keys.len();
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(count)
    }

    /// 批量将已通过一键并行开发派发的未阻塞 Todo 任务流转为 Doing 并绑定执行人
    pub fn flow_mark_parallel_tasks_doing(
        &self,
        workspace_id: Uuid,
        task_keys: &[String],
        assignee: &str,
    ) -> Result<Vec<FlowTask>> {
        self.flow_mark_parallel_tasks_doing_ex(workspace_id, task_keys, assignee, &[], false)
    }

    /// 批量将未阻塞 Todo 及孤儿 Doing（离线指派或同名新终端复用）任务接管为 Doing 并绑定执行人
    pub fn flow_mark_parallel_tasks_doing_ex(
        &self,
        workspace_id: Uuid,
        task_keys: &[String],
        assignee: &str,
        reclaim_keys: &[String],
        newly_spawned: bool,
    ) -> Result<Vec<FlowTask>> {
        let clean_assignee = assignee.trim().trim_start_matches('@').to_string();
        if clean_assignee.is_empty() {
            bail!("目标终端不能为空");
        }
        let biz_repos = self.prelock_business_repos(workspace_id);
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let base_heads = collect_base_heads_locked(&biz_repos, ws);
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let now = now_unix_ts();
        let alive_agents: HashSet<String> = ws
            .terminals
            .iter()
            .filter(|t| t.is_alive() && t.provider_id != "shell")
            .map(|t| t.agent_name.clone())
            .collect();
        let reclaim_set: HashSet<&str> = reclaim_keys
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();

        let transitioned = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let snapshot_tasks = overlay.tasks.clone();
            let bugs = overlay.bugs.clone();
            let mut seen = HashSet::new();
            let mut transitioned = Vec::new();
            for raw_key in task_keys {
                let key = raw_key.trim();
                if key.is_empty() || !seen.insert(key.to_string()) {
                    continue;
                }
                if let Some(t) = overlay.tasks.iter_mut().find(|t| t.key == key)
                    && !is_manual_acceptance_task(t)
                    && !is_task_blocked(t, &snapshot_tasks)
                    && Self::bug_dispatch_block(&bugs, &snapshot_tasks, key).is_none()
                {
                    let can_take = if t.status == SwarmTaskStatus::Todo {
                        true
                    } else if t.status == SwarmTaskStatus::Doing
                        && !t.assignee.as_deref().is_some_and(is_human_actor)
                    {
                        let clean_task_assignee = t
                            .assignee
                            .as_deref()
                            .map(|a| a.trim().trim_start_matches('@'))
                            .filter(|s| !s.is_empty());
                        let is_offline_orphan =
                            clean_task_assignee.is_none_or(|a| !alive_agents.contains(a));
                        let is_same_name_reclaim = newly_spawned
                            && reclaim_set.contains(key)
                            && clean_task_assignee == Some(clean_assignee.as_str());
                        is_offline_orphan || is_same_name_reclaim
                    } else {
                        false
                    };
                    if can_take {
                        t.status = SwarmTaskStatus::Doing;
                        t.assignee = Some(clean_assignee.clone());
                        t.stop_hook_hint = false;
                        if t.base_head_commits.is_empty() && !base_heads.is_empty() {
                            t.base_head_commits = base_heads.clone();
                        }
                        t.updated_at = now;
                        t.history.push(FlowTaskEvent {
                            timestamp: now,
                            actor: clean_assignee.clone(),
                            kind: "parallel_dispatched".to_string(),
                            note: "一键并行开发已派发，转入进行中".to_string(),
                        });
                        transitioned.push(t.clone());
                    }
                }
            }
            if !transitioned.is_empty() {
                let snap = overlay.clone();
                Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
            }
            transitioned
        };

        if !transitioned.is_empty() {
            let keys_summary: Vec<&str> = transitioned.iter().map(|t| t.key.as_str()).collect();
            let from_label = format_actor_label(&ws.terminals, "user");
            let to_label = format_actor_label(&ws.terminals, &clean_assignee);
            Self::append_timeline_disk(
                &self.arbiter_home,
                &mut ws.timeline,
                TimelineEvent {
                    timestamp: now,
                    workspace_id,
                    from: "user".to_string(),
                    to: clean_assignee.clone(),
                    from_label,
                    to_label,
                    kind: "parallel_dispatched".to_string(),
                    summary: format!(
                        "一键并行开发派发 {} 项任务给 @{}: {}",
                        transitioned.len(),
                        clean_assignee,
                        keys_summary.join(", ")
                    ),
                },
            );
            drop(map);
            self.mark_workspace_spec_dirty(workspace_id);
        }
        Ok(transitioned)
    }

    pub fn flow_claim_task(&self, workspace_id: Uuid, key: &str, agent: &str) -> Result<FlowTask> {
        let clean = agent.trim().trim_start_matches('@').to_string();
        let cfg_pre = self.workspace_flow_config(workspace_id);
        let (biz_repos, _) = self.workspace_business_repos(workspace_id, &cfg_pre);
        let mut base_heads = HashMap::new();
        for (repo_name, repo_path) in biz_repos {
            if let Some(sha) = git_head_commit_sha(&repo_path) {
                base_heads.insert(repo_name, sha);
            }
        }
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        if base_heads.is_empty() {
            for d in collect_ws_git_dirs(ws) {
                if let Some(sha) = git_head_commit_sha(&d) {
                    let name = d
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("workspace")
                        .to_string();
                    base_heads.insert(name, sha);
                }
            }
        }
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        Self::cancel_pending_code_reviews_locked(
            &self.arbiter_home,
            &self.pending_code_reviews,
            workspace_id,
            ws,
            CancelScope::TaskInvalidated {
                change_key: skey.clone(),
                task_key: key.to_string(),
            },
            "任务已被重新认领",
        );
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let snapshot = overlay.tasks.clone();
        if let Some(msg) = Self::bug_dispatch_block(&overlay.bugs, &snapshot, key) {
            bail!("{msg}");
        }
        let task = overlay
            .tasks
            .iter_mut()
            .find(|t| t.key == key)
            .with_context(|| format!("未找到任务 #{key}"))?;
        if is_manual_acceptance_task(task) && !is_human_actor(&clean) {
            bail!("任务 #{key} 为人工验收任务，不允许 AI 终端认领");
        }
        if let Some(conflict) = check_claim_conflict(task, &clean) {
            bail!("{conflict}");
        }
        if is_task_blocked(task, &snapshot) {
            bail!("任务 #{key} 前置依赖尚未完成，暂不可认领");
        }
        let now = now_unix_ts();
        task.status = SwarmTaskStatus::Doing;
        task.assignee = Some(clean.clone());
        task.clear_review_dispatch();
        task.stop_hook_hint = false;
        if !base_heads.is_empty() {
            task.base_head_commits = base_heads;
        }
        task.updated_at = now;
        task.history.push(FlowTaskEvent {
            timestamp: now,
            actor: clean,
            kind: "claimed".to_string(),
            note: "主动认领任务".to_string(),
        });
        let cloned = task.clone();
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(cloned)
    }

    pub fn flow_submit_task(
        &self,
        workspace_id: Uuid,
        key: &str,
        actor: &str,
        note: Option<String>,
    ) -> Result<FlowTask> {
        self.flow_submit_task_with_outcome(workspace_id, key, actor, note)
            .map(|(t, _)| t)
    }

    pub fn flow_submit_task_with_outcome(
        &self,
        workspace_id: Uuid,
        key: &str,
        actor: &str,
        note: Option<String>,
    ) -> Result<(FlowTask, ReviewDeliveryOutcome)> {
        self.flow_submit_task_with_scope(workspace_id, key, actor, note, Vec::new(), Vec::new())
    }

    pub fn flow_submit_task_with_scope(
        &self,
        workspace_id: Uuid,
        key: &str,
        actor: &str,
        note: Option<String>,
        files: Vec<String>,
        commits: Vec<String>,
    ) -> Result<(FlowTask, ReviewDeliveryOutcome)> {
        let actor_clean = actor.trim().trim_start_matches('@').to_string();
        let clean_files: Vec<String> = files
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let clean_commits: Vec<String> = commits
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let biz_repos = self.prelock_business_repos(workspace_id);
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map
            .get_mut(&workspace_id)
            .with_context(|| format!("未找到工作区 {workspace_id}"))?;
        let cfg = self.review_flow_config_locked(workspace_id, ws)?;
        let skey = active_overlay_key(&cfg);
        let git_dirs = merge_handoff_git_dirs(&biz_repos, ws);
        let actor_exclude = (!is_human_actor(&actor_clean) && !actor_clean.is_empty())
            .then_some(actor_clean.as_str());
        let now = now_unix_ts();

        let (is_manual, effective_rev, auto_reused_reviewer, reuse_dispatch_id) = {
            let terminals_ref = &ws.terminals;
            let disk_overlay;
            let overlay = if let Some(overlay) = ws.flow_overlays.get(&skey) {
                overlay
            } else {
                disk_overlay = Self::read_overlay_disk(&self.arbiter_home, workspace_id, &skey);
                &disk_overlay
            };
            let task = overlay
                .tasks
                .iter()
                .find(|t| t.key == key)
                .with_context(|| format!("未找到任务 #{key}"))?;
            let is_manual = is_manual_acceptance_task(task);
            let task_assignee_clean = task
                .assignee
                .as_deref()
                .map(|s| s.trim().trim_start_matches('@').to_string())
                .filter(|s| !s.is_empty());
            let is_not_excluded = |name: &str| {
                let clean = name.trim().trim_start_matches('@');
                task_assignee_clean.as_deref() != Some(clean) && actor_exclude != Some(clean)
            };
            let (effective_rev, auto_reused_reviewer) = if is_manual || !cfg.external_code_review {
                (None, false)
            } else if let Some(rev) = task
                .reviewer
                .as_deref()
                .filter(|r| {
                    is_not_excluded(r)
                        && Self::is_compliant_code_review_terminal(terminals_ref, r, &skey, None)
                })
                .map(|r| r.trim().trim_start_matches('@').to_string())
            {
                (Some(rev), false)
            } else if let Some(rev) = terminals_ref
                .iter()
                .enumerate()
                .filter(|(_, t)| {
                    t.is_alive()
                        && t.provider_id != "shell"
                        && t.has_caller_token()
                        && is_not_excluded(&t.agent_name)
                        && is_code_review_phase_tag(t.phase_tag().as_deref(), &skey)
                })
                .max_by_key(|(idx, t)| (t.last_output_at(), *idx))
                .map(|(_, t)| t.agent_name.clone())
            {
                (Some(rev), true)
            } else {
                (None, false)
            };
            // 重复提交复用进行中的派发 ID，保证同一派发只留 1 份审查包
            let reuse_dispatch_id = matches!(
                task.review_dispatch_state,
                ReviewDispatchState::Queued | ReviewDispatchState::InFlight
            )
            .then(|| task.active_review_dispatch_id.clone())
            .flatten();
            (is_manual, effective_rev, auto_reused_reviewer, reuse_dispatch_id)
        };
        let is_human = is_human_actor(&actor_clean);
        let is_auto_hop = !is_human;
        Self::cancel_pending_code_reviews_locked(
            &self.arbiter_home,
            &self.pending_code_reviews,
            workspace_id,
            ws,
            CancelScope::TaskInvalidated {
                change_key: skey.clone(),
                task_key: key.to_string(),
            },
            "任务重新提交审查",
        );
        let review_msg = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let task = overlay.tasks.iter_mut().find(|t| t.key == key)
                .with_context(|| format!("未找到任务 #{key}"))?;
            let note_str = note.map(|s| s.trim().to_string()).unwrap_or_default();
            if !note_str.is_empty() {
                task.note = note_str.clone();
            }
            task.submitted_files = clean_files;
            task.submitted_commits = clean_commits;
            task.status = SwarmTaskStatus::Review;
            task.stop_hook_hint = false;
            task.reviewer = None;
            task.clear_review_dispatch();
            task.updated_at = now;
            task.history.push(FlowTaskEvent {
                timestamp: now,
                actor: actor_clean.clone(),
                kind: "submitted".to_string(),
                note: if note_str.is_empty() {
                    "提交审查".to_string()
                } else {
                    note_str.clone()
                },
            });

            let handoff_path = write_handoff_packet(
                &self.arbiter_home,
                workspace_id,
                &format!("submit-{}-r{}", sanitize_key(key), task.review_rounds + 1),
                &format!("提交审查 · #{} {}", task.key, task.title),
                &cfg,
                task,
                &git_dirs,
                &format!(
                    "提交人: @{actor_clean}\n说明: {}",
                    if task.note.is_empty() { "已完成实现" } else { &task.note }
                ),
            );
            let handoff_hint = handoff_path
                .as_ref()
                .map(|p| format!("\n结构化交接包: `{}`", p.display()))
                .unwrap_or_default();
            let spec_hint = match (cfg.spec_root.as_ref(), cfg.active_change.as_deref()) {
                (Some(r), Some(c)) if cfg.mode != FlowMode::Scratch => format!(
                    "\n参考规范: `{}`",
                    r.join("openspec").join("changes").join(c).display()
                ),
                _ => String::new(),
            };
            format!(
                "[Spec 任务待审查 · #{key}] {}\n来自 @{actor_clean} 提交说明: {}{spec_hint}{handoff_hint}\n请审阅改动与交接包：\n- 通过: `arbiter-ctl spec approve {key} \"审查通过说明\"`\n- 打回: `arbiter-ctl spec reject {key} \"具体修改意见\" [--finding file:line:msg]`",
                task.title,
                if task.note.is_empty() {
                    "已完成实现"
                } else {
                    &task.note
                }
            )
        };

        let mut pending_req_opt: Option<PendingCodeReviewRequest> = None;
        let mut timeline_ev_opt: Option<TimelineEvent> = None;
        let outcome: ReviewDeliveryOutcome;
        if is_human {
            Self::reset_auto_hop_locked(&self.arbiter_home, workspace_id, ws);
        }
        let delivery_result: Option<(String, Result<(), String>)> = if let Some(rev) = effective_rev
        {
            let blocked_by_circuit =
                is_auto_hop && (ws.circuit_broken || ws.auto_hop_count >= MAX_AUTO_HOPS);
            let res = if blocked_by_circuit {
                Self::trigger_circuit_break_locked(
                    &self.arbiter_home,
                    &self.pending_code_reviews,
                    workspace_id,
                    ws,
                    "自动接力跳数已触发熔断，未自动投递审查包",
                );
                Err("自动接力跳数已触发熔断，未自动投递审查包".to_string())
            } else {
                {
                    let overlay =
                        Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
                    if let Some(task) = overlay.tasks.iter_mut().find(|t| t.key == key) {
                        task.review_dispatch_state = ReviewDispatchState::Queued;
                        task.active_review_dispatch_id = Some(
                            reuse_dispatch_id
                                .clone()
                                .unwrap_or_else(|| Uuid::new_v4().to_string()),
                        );
                        task.review_dispatch_actor = Some(actor_clean.clone());
                    }
                }
                match self.commit_review_delivery_locked(
                    workspace_id,
                    ws,
                    &skey,
                    key,
                    &rev,
                    &actor_clean,
                    review_msg.clone(),
                    is_auto_hop,
                    auto_reused_reviewer.then_some(StageSlot::Critic),
                ) {
                    Ok(ReviewCommitOutcome::Skipped) => {
                        Err("审查任务状态已变化，未自动投递".to_string())
                    }
                    Ok(_) => Ok(()),
                    Err(e) => Err(format!("{e:#}")),
                }
            };
            Some((rev, res))
        } else {
            None
        };

        let circuit_tripped = ws.circuit_broken || ws.auto_hop_count >= MAX_AUTO_HOPS;
        let mut need_circuit_break_for_review = false;
        let from_label = format_actor_label(&ws.terminals, &actor_clean);
        let task_cloned = {
            let overlay = ws
                .flow_overlays
                .entry(skey.clone())
                .or_insert_with(|| Self::load_overlay_disk(&self.arbiter_home, workspace_id, &skey));
            let task = overlay
                .tasks
                .iter_mut()
                .find(|t| t.key == key)
                .with_context(|| format!("未找到任务 #{key}"))?;
            match delivery_result {
                Some((_, Ok(()))) => {
                    // 入队成功即 Delivered：字段由 commit_review_delivery_locked 写入，这里不再旁路覆盖
                    outcome = ReviewDeliveryOutcome::Delivered;
                }
                Some((_, Err(reason))) => {
                    task.reviewer = None;
                    task.clear_review_dispatch();
                    let note_txt = format!("等待审查（未自动投递）：{reason}");
                    task.history.push(FlowTaskEvent {
                        timestamp: now,
                        actor: "system".to_string(),
                        kind: "review_pending_undelivered".to_string(),
                        note: note_txt.clone(),
                    });
                    timeline_ev_opt = Some(TimelineEvent {
                        timestamp: now,
                        workspace_id,
                        from: actor_clean.clone(),
                        to: "board".to_string(),
                        from_label,
                        to_label: Some("看板审查区".to_string()),
                        kind: "review_pending_undelivered".to_string(),
                        summary: format!("#{} {} {note_txt}", task.key, task.title),
                    });
                    outcome = ReviewDeliveryOutcome::NotAutoDelivered;
                }
                None => {
                    task.reviewer = None;
                    task.clear_review_dispatch();
                    if !is_manual && cfg.external_code_review {
                        if is_auto_hop && circuit_tripped {
                            need_circuit_break_for_review = true;
                            let note_txt =
                                "等待审查（未自动投递）：自动接力跳数已触发熔断".to_string();
                            task.history.push(FlowTaskEvent {
                                timestamp: now,
                                actor: "system".to_string(),
                                kind: "review_pending_undelivered".to_string(),
                                note: note_txt.clone(),
                            });
                            timeline_ev_opt = Some(TimelineEvent {
                                timestamp: now,
                                workspace_id,
                                from: actor_clean.clone(),
                                to: "board".to_string(),
                                from_label,
                                to_label: Some("看板审查区".to_string()),
                                kind: "review_pending_undelivered".to_string(),
                                summary: format!("#{} {} {note_txt}", task.key, task.title),
                            });
                            outcome = ReviewDeliveryOutcome::NotAutoDelivered;
                        } else {
                            let did = reuse_dispatch_id
                                .unwrap_or_else(|| Uuid::new_v4().to_string());
                            task.review_dispatch_state = ReviewDispatchState::Queued;
                            task.active_review_dispatch_id = Some(did.clone());
                            task.review_dispatch_actor = Some(actor_clean.clone());
                            pending_req_opt = Some(PendingCodeReviewRequest {
                                workspace_id,
                                change_key: skey.clone(),
                                task_key: task.key.clone(),
                                actor: actor_clean.clone(),
                                review_msg,
                                review_dispatch_id: did,
                                expected_revision: task.revision,
                                expected_review_rounds: task.review_rounds,
                                is_auto: is_auto_hop,
                            });
                            outcome = ReviewDeliveryOutcome::QueuedBackgroundSpawn;
                        }
                    } else {
                        if !is_manual {
                            task.history.push(FlowTaskEvent {
                                timestamp: now,
                                actor: "system".to_string(),
                                kind: "review_pending_undelivered".to_string(),
                                note: "未开启外部代码交叉互审，等待审查（未自动投递）".to_string(),
                            });
                            timeline_ev_opt = Some(TimelineEvent {
                                timestamp: now,
                                workspace_id,
                                from: actor_clean.clone(),
                                to: "board".to_string(),
                                from_label,
                                to_label: Some("看板审查区".to_string()),
                                kind: "review_pending_undelivered".to_string(),
                                summary: format!(
                                    "#{} {} 等待审查（未自动投递 · 外部代码交叉互审已关闭）",
                                    task.key, task.title
                                ),
                            });
                        }
                        outcome = ReviewDeliveryOutcome::NotAutoDelivered;
                    }
                }
            }
            let cloned = task.clone();
            mark_passed_command_checks_stale(overlay);
            let snap = overlay.clone();
            if let Err(e) = Self::write_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap) {
                if pending_req_opt.is_none() {
                    eprintln!("[arbiter-swarm] 提交审查落盘 overlay 失败: {e:#}");
                    cloned
                } else {
                    // 先落盘后入队：落盘失败时不入队，标记 Failed 并把 tasks.md 的 [x] 回退为 [ ]
                    if let Some(t) = overlay.tasks.iter_mut().find(|t| t.key == key) {
                        t.review_dispatch_state = ReviewDispatchState::Failed;
                        t.review_dispatch_note = format!("{e:#}");
                    }
                    let paths = self.resolve_workspace_tasks_paths(workspace_id, &cfg);
                    update_workspace_task_done_state(&paths, key, &cloned.title, false);
                    bail!("审查派发状态写盘失败，未入队，请重试: {e:#}");
                }
            } else {
                cloned
            }
        };

        if need_circuit_break_for_review {
            Self::trigger_circuit_break_locked(
                &self.arbiter_home,
                &self.pending_code_reviews,
                workspace_id,
                ws,
                "自动接力跳数已触发熔断，未自动拉起审查会话",
            );
        }
        if let Some(ev) = timeline_ev_opt {
            Self::append_timeline_disk(&self.arbiter_home, &mut ws.timeline, ev);
        }
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        if let Some(req) = pending_req_opt {
            self.push_pending_code_review(req);
        }
        self.notify_ui();
        Ok((task_cloned, outcome))
    }

    /// 后台拉起专属审查终端前第一层队列身份与开关核验（防切变更/过期错拉终端）
    pub fn validate_pending_code_review(
        &self,
        req: &PendingCodeReviewRequest,
    ) -> PendingCodeReviewDecision {
        let Ok(mut map) = self.workspaces.lock() else {
            return PendingCodeReviewDecision::Drop;
        };
        let Some(ws) = map.get_mut(&req.workspace_id) else {
            return PendingCodeReviewDecision::Drop;
        };
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, req.workspace_id, ws);
        if !cfg.external_code_review {
            return PendingCodeReviewDecision::Drop;
        }
        let active_key = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(
            &self.arbiter_home,
            req.workspace_id,
            ws,
            &req.change_key,
        );
        let Some(task) = overlay.tasks.iter().find(|t| t.key == req.task_key) else {
            return PendingCodeReviewDecision::Drop;
        };
        if task.status != SwarmTaskStatus::Review
            || is_manual_acceptance_task(task)
            || task.escalated
            || task.active_review_dispatch_id.as_deref() != Some(req.review_dispatch_id.as_str())
            || !matches!(
                task.review_dispatch_state,
                ReviewDispatchState::Queued | ReviewDispatchState::InFlight
            )
            || task.revision != req.expected_revision
            || task.review_rounds != req.expected_review_rounds
        {
            return PendingCodeReviewDecision::Drop;
        }
        if active_key != req.change_key {
            return PendingCodeReviewDecision::MarkUndelivered {
                reason: "工作区已切换至其他变更，待切回后手动派发".to_string(),
            };
        }
        if req.is_auto && (ws.circuit_broken || ws.auto_hop_count >= MAX_AUTO_HOPS) {
            return PendingCodeReviewDecision::MarkUndelivered {
                reason: "工作区处于自动流转熔断状态，待人工确认后派发".to_string(),
            };
        }
        PendingCodeReviewDecision::Ready
    }

    /// 后台或手动将处于 `Review` 态的非人工任务投递至本变更合规 `code_review:<change_key>` 终端；投递前复核终态避免竞态误投
    /// `Ok(true)` 含「已入队但落盘待对账」（`DeferredCommitRetry`），对账由 `reconcile_pending_review_commits` 自愈
    pub fn flow_deliver_code_review(
        &self,
        workspace_id: Uuid,
        task_key: &str,
        target_agent: &str,
        actor: &str,
        review_msg: String,
    ) -> Result<bool> {
        Ok(!matches!(
            self.flow_deliver_code_review_ex(workspace_id, task_key, target_agent, actor, review_msg)?,
            ReviewCommitOutcome::Skipped
        ))
    }

    /// 三阶段提交：Phase 1 带 `pending_overlay_commit` 入队并确认 `inboxes.json` 落盘；Phase 2 写 overlay `Delivered`；
    /// Phase 3 仅在 Phase 2 成功后放行。Phase 2 失败先撤回重存，撤回也失败则保留包并置位对账标记
    pub fn flow_deliver_code_review_ex(
        &self,
        workspace_id: Uuid,
        task_key: &str,
        target_agent: &str,
        actor: &str,
        review_msg: String,
    ) -> Result<ReviewCommitOutcome> {
        let cfg = self.workspace_flow_config(workspace_id);
        let skey = active_overlay_key(&cfg);
        self.flow_deliver_code_review_inner(
            workspace_id,
            &skey,
            task_key,
            target_agent,
            actor,
            review_msg,
            None,
            None,
            !is_human_actor(actor),
            None,
            None,
        )
    }

    /// 按显式 `expected_change_key`、期望修订与轮次投递代码审查包（严禁重读 `active_overlay_key`）
    #[allow(clippy::too_many_arguments)]
    pub fn flow_deliver_code_review_for_change(
        &self,
        workspace_id: Uuid,
        expected_change_key: &str,
        task_key: &str,
        target_agent: &str,
        actor: &str,
        review_msg: String,
        expected_revision: Option<u32>,
        expected_review_rounds: Option<u32>,
        is_auto: bool,
    ) -> Result<bool> {
        self.flow_deliver_code_review_for_change_with_pre_compact(
            workspace_id,
            expected_change_key,
            task_key,
            target_agent,
            actor,
            review_msg,
            expected_revision,
            expected_review_rounds,
            is_auto,
            None,
        )
    }

    /// 按显式 `expected_change_key`、期望修订与轮次投递代码审查包（支持复用空闲终端前按阶段槽位触发预紧缩）
    #[allow(clippy::too_many_arguments)]
    pub fn flow_deliver_code_review_for_change_with_pre_compact(
        &self,
        workspace_id: Uuid,
        expected_change_key: &str,
        task_key: &str,
        target_agent: &str,
        actor: &str,
        review_msg: String,
        expected_revision: Option<u32>,
        expected_review_rounds: Option<u32>,
        is_auto: bool,
        pre_compact_slot: Option<StageSlot>,
    ) -> Result<bool> {
        Ok(!matches!(
            self.flow_deliver_code_review_inner(
                workspace_id,
                expected_change_key,
                task_key,
                target_agent,
                actor,
                review_msg,
                expected_revision,
                expected_review_rounds,
                is_auto,
                pre_compact_slot,
                None,
            )?,
            ReviewCommitOutcome::Skipped
        ))
    }

    pub fn deliver_pending_code_review(
        &self,
        req: &PendingCodeReviewRequest,
        target: &str,
        pre_compact_slot: Option<StageSlot>,
    ) -> Result<bool> {
        Ok(!matches!(
            self.flow_deliver_code_review_inner(
                req.workspace_id,
                &req.change_key,
                &req.task_key,
                target,
                &req.actor,
                req.review_msg.clone(),
                Some(req.expected_revision),
                Some(req.expected_review_rounds),
                req.is_auto,
                pre_compact_slot,
                Some(req),
            )?,
            ReviewCommitOutcome::Skipped
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn flow_deliver_code_review_inner(
        &self,
        workspace_id: Uuid,
        expected_change_key: &str,
        task_key: &str,
        target_agent: &str,
        actor: &str,
        review_msg: String,
        expected_revision: Option<u32>,
        expected_review_rounds: Option<u32>,
        is_auto: bool,
        pre_compact_slot: Option<StageSlot>,
        req: Option<&PendingCodeReviewRequest>,
    ) -> Result<ReviewCommitOutcome> {
        let target_clean = target_agent.trim().trim_start_matches('@').to_string();
        let actor_clean = actor.trim().trim_start_matches('@').to_string();
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map
            .get_mut(&workspace_id)
            .with_context(|| format!("未找到工作区 {workspace_id}"))?;
        let cfg = self.review_flow_config_locked(workspace_id, ws)?;
        if is_auto && !cfg.external_code_review {
            return Ok(ReviewCommitOutcome::Skipped);
        }
        if active_overlay_key(&cfg) != expected_change_key {
            return Ok(ReviewCommitOutcome::Skipped);
        }
        let task_assignee = {
            let disk_overlay;
            let overlay = if let Some(overlay) = ws.flow_overlays.get(expected_change_key) {
                overlay
            } else {
                disk_overlay =
                    Self::read_overlay_disk(&self.arbiter_home, workspace_id, expected_change_key);
                &disk_overlay
            };
            let Some(task) = overlay.tasks.iter().find(|t| t.key == task_key) else {
                return Ok(ReviewCommitOutcome::Skipped);
            };
            if task.status != SwarmTaskStatus::Review
                || is_manual_acceptance_task(task)
                || task.escalated
                || task.review_dispatch_state == ReviewDispatchState::Delivered
                || expected_revision.is_some_and(|r| task.revision != r)
                || expected_review_rounds.is_some_and(|rr| task.review_rounds != rr)
                || req.is_some_and(|r| {
                    task.active_review_dispatch_id.as_deref() != Some(r.review_dispatch_id.as_str())
                        || !matches!(
                            task.review_dispatch_state,
                            ReviewDispatchState::Queued | ReviewDispatchState::InFlight
                        )
                })
            {
                return Ok(ReviewCommitOutcome::Skipped);
            }
            task.assignee.clone()
        };
        if !Self::is_compliant_code_review_terminal(
            &ws.terminals,
            &target_clean,
            expected_change_key,
            task_assignee.as_deref(),
        ) {
            bail!(
                "目标审查终端 @{target_clean} 不在线、不匹配当前变更标签 {expected_change_key}、缺少终端令牌或与执行者冲突"
            );
        }
        if !is_human_actor(&actor_clean) && target_clean == actor_clean {
            bail!("目标审查终端 @{target_clean} 不能与提交人 @{actor_clean} 相同");
        }
        let is_human = is_human_actor(&actor_clean);
        let is_auto_hop = is_auto && !is_human;
        if is_auto_hop && (ws.circuit_broken || ws.auto_hop_count >= MAX_AUTO_HOPS) {
            Self::trigger_circuit_break_locked(
                &self.arbiter_home,
                &self.pending_code_reviews,
                workspace_id,
                ws,
                "自动接力跳数已触发熔断，未自动投递审查包",
            );
            bail!("自动接力跳数已触发熔断，未自动投递审查包");
        }
        if is_human {
            Self::reset_auto_hop_locked(&self.arbiter_home, workspace_id, ws);
        }
        let outcome = self.commit_review_delivery_locked(
            workspace_id,
            ws,
            expected_change_key,
            task_key,
            &target_clean,
            &actor_clean,
            review_msg,
            is_auto_hop,
            pre_compact_slot,
        )?;
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(outcome)
    }

    /// 把本轮字符串令牌写进审查包命令行，重写已有 `--review-dispatch-id`，避免旧轮次令牌残留
    fn bind_review_dispatch_token(msg: &str, did: &str) -> String {
        let mut lines: Vec<String> = msg
            .lines()
            .filter(|line| !line.starts_with("审查轮次令牌:"))
            .map(|line| {
                const FLAG: &str = "--review-dispatch-id ";
                if let Some(idx) = line.find(FLAG) {
                    let rest = &line[idx + FLAG.len()..];
                    let end = rest
                        .find(|c: char| c.is_whitespace() || c == '`')
                        .unwrap_or(rest.len());
                    let mut out = String::new();
                    out.push_str(&line[..idx + FLAG.len()]);
                    out.push_str(did);
                    out.push_str(&rest[end..]);
                    out
                } else if (line.contains("arbiter-ctl spec approve ")
                    || line.contains("arbiter-ctl spec reject "))
                    && let Some(tick) = line.rfind('`')
                {
                    let mut out = String::new();
                    out.push_str(&line[..tick]);
                    out.push_str(" --review-dispatch-id ");
                    out.push_str(did);
                    out.push_str(&line[tick..]);
                    out
                } else {
                    line.to_string()
                }
            })
            .collect();
        lines.push(format!(
            "审查轮次令牌: {did}（通过或打回必须附带 --review-dispatch-id {did}）"
        ));
        lines.join("\n")
    }

    /// 锁内三阶段提交（调用方已持有 `workspaces` 锁）：Phase 0 先持久化 `InFlight`；Phase 1 带 `pending_overlay_commit` 入队；
    /// Phase 2 写 overlay `Delivered`；Phase 3 放行。任一阶段落盘失败都留给对账自愈
    #[allow(clippy::too_many_arguments)]
    fn commit_review_delivery_locked(
        &self,
        workspace_id: Uuid,
        ws: &mut WorkspaceSwarmState,
        skey: &str,
        task_key: &str,
        target_clean: &str,
        actor_clean: &str,
        review_msg: String,
        is_auto_hop: bool,
        pre_compact_slot: Option<StageSlot>,
    ) -> Result<ReviewCommitOutcome> {
        // Phase 0：确定派发 ID（Queued/InFlight 复用，其余新建）并先持久化 InFlight，崩溃后可对账
        let did = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, skey);
            let Some(task) = overlay.tasks.iter_mut().find(|t| t.key == task_key) else {
                return Ok(ReviewCommitOutcome::Skipped);
            };
            let did = match (task.review_dispatch_state, task.active_review_dispatch_id.clone()) {
                (ReviewDispatchState::Queued | ReviewDispatchState::InFlight, Some(id)) => id,
                _ => Uuid::new_v4().to_string(),
            };
            if task.review_dispatch_state != ReviewDispatchState::InFlight
                || task.active_review_dispatch_id.as_deref() != Some(did.as_str())
            {
                task.review_dispatch_state = ReviewDispatchState::InFlight;
                task.active_review_dispatch_id = Some(did.clone());
                task.review_dispatch_actor = Some(actor_clean.to_string());
                let snap = overlay.clone();
                Self::write_overlay_disk(&self.arbiter_home, workspace_id, skey, &snap)?;
            }
            did
        };

        // Phase 1
        let review_msg = Self::bind_review_dispatch_token(&review_msg, &did);
        let has_did = |m: &PendingMessage| m.review_dispatch_id.as_deref() == Some(did.as_str());
        let already = ws.inboxes.get(target_clean).is_some_and(|q| q.iter().any(has_did))
            || ws.in_flight.get(target_clean).is_some_and(|f| has_did(&f.message));
        if !already {
            Self::deliver_or_enqueue_checked_locked(
                &self.arbiter_home,
                workspace_id,
                ws,
                target_clean,
                actor_clean,
                review_msg,
                "review_handoff",
                is_auto_hop,
                Some(&did),
                None,
                pre_compact_slot,
            )?;
        }

        // Phase 2
        let now = now_unix_ts();
        let (write_res, prev_task) = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, skey);
            let task = overlay
                .tasks
                .iter_mut()
                .find(|t| t.key == task_key)
                .with_context(|| format!("未找到任务 #{task_key}"))?;
            let prev = task.clone();
            task.reviewer = Some(target_clean.to_string());
            task.review_delivered = true;
            task.review_dispatch_state = ReviewDispatchState::Delivered;
            task.updated_at = now;
            task.history.push(FlowTaskEvent {
                timestamp: now,
                actor: target_clean.to_string(),
                kind: "review_delivered".to_string(),
                note: format!("已自动投递至独立代码审查终端 @{target_clean}"),
            });
            let snap = overlay.clone();
            (Self::write_overlay_disk(&self.arbiter_home, workspace_id, skey, &snap), prev)
        };
        if let Err(e) = write_res {
            if let Some(t) = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, skey)
                .tasks
                .iter_mut()
                .find(|t| t.key == task_key)
            {
                *t = prev_task;
            }
            // 只能撤回本次刚入队、尚未被领取的包；已存在或已领取的交给对账
            let retract_pos = (!already)
                .then(|| {
                    ws.inboxes
                        .get(target_clean)
                        .and_then(|q| q.iter().position(has_did))
                })
                .flatten();
            if let Some(pos) = retract_pos {
                let removed = ws.inboxes.get_mut(target_clean).and_then(|q| q.remove(pos));
                if Self::save_inboxes_disk_locked(&self.arbiter_home, workspace_id, ws) {
                    return Err(e.context("审查状态落盘失败，审查包已撤回"));
                }
                if let Some(mut m) = removed {
                    m.pending_overlay_commit = true;
                    ws.inboxes.entry(target_clean.to_string()).or_default().insert(pos, m);
                }
            }
            ws.needs_review_commit_reconcile = true;
            ws.review_commit_reconcile_failed_at = Some(Instant::now());
            self.any_review_commit_reconcile_pending.store(true, Ordering::Relaxed);
            eprintln!("[arbiter-swarm] 审查包已入队但 overlay Delivered 落盘失败，等待对账: {e:#}");
            return Ok(ReviewCommitOutcome::DeferredCommitRetry);
        }

        // Phase 3
        if let Some(m) = ws
            .inboxes
            .get_mut(target_clean)
            .and_then(|q| q.iter_mut().find(|m| has_did(m)))
        {
            m.pending_overlay_commit = false;
        }
        if !Self::save_inboxes_disk_locked(&self.arbiter_home, workspace_id, ws) {
            // 磁盘上仍带标记；重启后对账见 overlay 已 Delivered 会自行放行
            ws.needs_review_commit_reconcile = true;
            ws.review_commit_reconcile_failed_at = Some(Instant::now());
            self.any_review_commit_reconcile_pending.store(true, Ordering::Relaxed);
        }
        Ok(ReviewCommitOutcome::Delivered)
    }

    /// 幂等对账 `pending_overlay_commit` 审查包：存活队列补写 `Delivered` 后放行；失活孤儿队列先落盘 `Queued(new_did)`
    /// 再删除 `old_did` 并重新入队；过时包直接清理。无锁快路径 + 失败 `>= 1s` 退避
    pub fn reconcile_pending_review_commits(&self) {
        if !self.any_review_commit_reconcile_pending.load(Ordering::Relaxed) {
            return;
        }
        let mut touched = false;
        {
            let Ok(mut map) = self.workspaces.lock() else {
                return;
            };
            let mut any_left = false;
            for (ws_id, ws) in map.iter_mut() {
                if !ws.needs_review_commit_reconcile {
                    continue;
                }
                if ws
                    .review_commit_reconcile_failed_at
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
                {
                    any_left = true;
                    continue;
                }
                if Self::reconcile_review_commits_locked(
                    &self.arbiter_home,
                    &self.pending_code_reviews,
                    *ws_id,
                    ws,
                ) {
                    ws.needs_review_commit_reconcile = false;
                    ws.review_commit_reconcile_failed_at = None;
                    touched = true;
                } else {
                    ws.review_commit_reconcile_failed_at = Some(Instant::now());
                    any_left = true;
                }
            }
            self.any_review_commit_reconcile_pending.store(any_left, Ordering::Relaxed);
        }
        if touched {
            self.notify_ui();
        }
    }

    /// 启动时扫描已加载 overlay：Queued/InFlight 且无收件箱包、无内存待拉起请求的任务重置为可重新派发
    pub fn recover_stranded_review_dispatches(&self) {
        let pending = self
            .pending_code_reviews
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let Ok(mut map) = self.workspaces.lock() else {
            return;
        };
        for (ws_id, ws) in map.iter_mut() {
            let inbox_dids: Vec<String> = ws
                .inboxes
                .values()
                .flat_map(|queue| queue.iter())
                .chain(ws.in_flight.values().map(|flight| &flight.message))
                .filter_map(|message| message.review_dispatch_id.clone())
                .collect();
            let mut dirty_keys = Vec::new();
            for (skey, overlay) in ws.flow_overlays.iter_mut() {
                let mut dirty = false;
                for task in &mut overlay.tasks {
                    if task.status != SwarmTaskStatus::Review
                        || !matches!(
                            task.review_dispatch_state,
                            ReviewDispatchState::Queued | ReviewDispatchState::InFlight
                        )
                    {
                        continue;
                    }
                    let did = task.active_review_dispatch_id.clone().unwrap_or_default();
                    let has_packet = !did.is_empty() && inbox_dids.iter().any(|d| d == &did);
                    let has_request = pending.iter().any(|req| {
                        req.workspace_id == *ws_id
                            && req.change_key == *skey
                            && req.task_key == task.key
                            && req.review_dispatch_id == did
                    });
                    if has_packet || has_request {
                        continue;
                    }
                    task.reviewer = None;
                    task.clear_review_dispatch();
                    dirty = true;
                }
                if dirty {
                    dirty_keys.push((skey.clone(), overlay.clone()));
                }
            }
            for (skey, snap) in dirty_keys {
                Self::save_overlay_disk(&self.arbiter_home, *ws_id, &skey, &snap);
            }
        }
    }

    fn reconcile_review_commits_locked(
        arbiter_home: &PathBuf,
        pending_code_reviews: &Mutex<Vec<PendingCodeReviewRequest>>,
        ws_id: Uuid,
        ws: &mut WorkspaceSwarmState,
    ) -> bool {
        let cfg = Self::ensure_flow_config_locked(arbiter_home, ws_id, ws);
        let skey = active_overlay_key(&cfg);
        let flagged: Vec<(String, String)> = ws
            .inboxes
            .iter()
            .flat_map(|(agent, q)| {
                q.iter()
                    .filter(|m| m.pending_overlay_commit)
                    .map(move |m| (agent.clone(), m.review_dispatch_id.clone().unwrap_or_default()))
            })
            .collect();
        let mut ok = true;
        let mut inbox_dirty = false;
        let orphan_contents: HashMap<String, String> = flagged
            .iter()
            .filter_map(|(agent, did)| {
                ws.inboxes.get(agent).and_then(|q| {
                    q.iter()
                        .find(|m| m.review_dispatch_id.as_deref() == Some(did.as_str()))
                        .map(|m| (did.clone(), m.content.clone()))
                })
            })
            .collect();
        for (agent, did) in flagged {
            let alive = ws.terminals.iter().any(|t| t.agent_name == agent && t.is_alive());
            let overlay = Self::ensure_overlay_locked(arbiter_home, ws_id, ws, &skey);
            let task_idx = overlay.tasks.iter().position(|t| {
                t.status == SwarmTaskStatus::Review
                    && t.active_review_dispatch_id.as_deref() == Some(did.as_str())
            });
            let mut clear_flag = false;
            let mut drop_msg = false;
            match task_idx {
                None => drop_msg = true,
                Some(i) if alive => {
                    let task = &mut overlay.tasks[i];
                    if task.review_dispatch_state == ReviewDispatchState::Delivered {
                        clear_flag = true;
                    } else {
                        let prev = task.clone();
                        let now = now_unix_ts();
                        task.reviewer = Some(agent.clone());
                        task.review_delivered = true;
                        task.review_dispatch_state = ReviewDispatchState::Delivered;
                        task.updated_at = now;
                        task.history.push(FlowTaskEvent {
                            timestamp: now,
                            actor: agent.clone(),
                            kind: "review_delivered".to_string(),
                            note: format!("对账补写：已投递至独立代码审查终端 @{agent}"),
                        });
                        let snap = overlay.clone();
                        if Self::write_overlay_disk(arbiter_home, ws_id, &skey, &snap).is_ok() {
                            clear_flag = true;
                        } else {
                            overlay.tasks[i] = prev;
                            ok = false;
                        }
                    }
                }
                Some(i) => {
                    let content = orphan_contents.get(&did).cloned().unwrap_or_default();
                    let task = &mut overlay.tasks[i];
                    let prev = task.clone();
                    let new_did = Uuid::new_v4().to_string();
                    task.reviewer = None;
                    task.review_delivered = false;
                    task.review_dispatch_state = ReviewDispatchState::Queued;
                    task.active_review_dispatch_id = Some(new_did.clone());
                    let actor = task.review_dispatch_actor.clone().unwrap_or_default();
                    let task_key = task.key.clone();
                    let (expected_revision, expected_review_rounds) = (task.revision, task.review_rounds);
                    let snap = overlay.clone();
                    if Self::write_overlay_disk(arbiter_home, ws_id, &skey, &snap).is_ok() {
                        // 孤儿审查包删除后必须重新入队；磁盘已是 Queued，内存队列失败则重置为可重新派发
                        if let Ok(mut g) = pending_code_reviews.lock() {
                            g.push(PendingCodeReviewRequest {
                                workspace_id: ws_id,
                                change_key: skey.clone(),
                                task_key,
                                is_auto: !is_human_actor(&actor),
                                actor,
                                review_msg: content,
                                review_dispatch_id: new_did,
                                expected_revision,
                                expected_review_rounds,
                            });
                        } else if let Some(task) = overlay.tasks.iter_mut().find(|t| {
                            t.active_review_dispatch_id.as_deref() == Some(new_did.as_str())
                        }) {
                            task.review_dispatch_state = ReviewDispatchState::Idle;
                            task.active_review_dispatch_id = None;
                            task.review_dispatch_actor = None;
                            let snap = overlay.clone();
                            let _ = Self::write_overlay_disk(arbiter_home, ws_id, &skey, &snap);
                        }
                        drop_msg = true;
                    } else {
                        overlay.tasks[i] = prev;
                        ok = false;
                    }
                }
            }
            if let Some(q) = ws.inboxes.get_mut(&agent) {
                if drop_msg {
                    let before = q.len();
                    q.retain(|m| m.review_dispatch_id.as_deref() != Some(did.as_str()));
                    inbox_dirty |= q.len() != before;
                } else if clear_flag {
                    for m in q.iter_mut().filter(|m| {
                        m.review_dispatch_id.as_deref() == Some(did.as_str())
                    }) {
                        m.pending_overlay_commit = false;
                        inbox_dirty = true;
                    }
                }
            }
        }
        if inbox_dirty && !Self::save_inboxes_disk_locked(arbiter_home, ws_id, ws) {
            ok = false;
        }
        ok
    }

    /// 后台拉起专属审查会话失败时的明确兜底：清零 reviewer 并写入未投递事件与协同时间线
    pub fn flow_mark_review_undelivered(
        &self,
        workspace_id: Uuid,
        task_key: &str,
        reason: &str,
    ) {
        let cfg = self.workspace_flow_config(workspace_id);
        let skey = active_overlay_key(&cfg);
        self.flow_mark_review_undelivered_for_change(
            workspace_id,
            &skey,
            task_key,
            None,
            None,
            reason,
        );
    }

    /// 按显式 `expected_change_key`、期望修订与轮次标记未自动投递（严禁重读活跃变更或覆盖已投递任务）
    pub fn flow_mark_review_undelivered_for_change(
        &self,
        workspace_id: Uuid,
        expected_change_key: &str,
        task_key: &str,
        expected_revision: Option<u32>,
        expected_review_rounds: Option<u32>,
        reason: &str,
    ) {
        self.report_review_undelivered(
            workspace_id,
            expected_change_key,
            task_key,
            expected_revision.zip(expected_review_rounds),
            reason,
            None,
        );
    }

    pub fn fail_pending_code_review(&self, req: &PendingCodeReviewRequest, reason: &str) {
        self.report_review_undelivered(
            req.workspace_id,
            &req.change_key,
            &req.task_key,
            Some((req.expected_revision, req.expected_review_rounds)),
            reason,
            Some(req.review_dispatch_id.as_str()),
        );
    }

    /// 仅在派发 ID 与状态仍匹配（或无 ID 且任务未 `Delivered`）时落盘 `Failed`，否则空操作
    fn report_review_undelivered(
        &self,
        workspace_id: Uuid,
        expected_change_key: &str,
        task_key: &str,
        expected: Option<(u32, u32)>,
        reason: &str,
        did: Option<&str>,
    ) {
        let Ok(mut map) = self.workspaces.lock() else {
            return;
        };
        let Some(ws) = map.get_mut(&workspace_id) else {
            return;
        };
        if !Self::mark_review_dispatch_failed_locked(
            &self.arbiter_home,
            workspace_id,
            ws,
            expected_change_key,
            task_key,
            did,
            expected,
            reason,
            true,
            false,
        ) {
            return;
        }
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
    }

    /// IPC 审查结论前置复核：绑定代次、任务唯一性、状态与审查人身份（终端令牌由 `authorize_approval` 在入口校验）。
    /// 调用方在实际任务流转期间持有 workspace 锁；重放由「任务已不处于 Review」拦截
    #[allow(clippy::too_many_arguments)]
    fn verify_ipc_review_verdict_locked(
        &self,
        workspace_id: Uuid,
        ws: &WorkspaceSwarmState,
        expected_cfg: &WorkspaceFlowConfig,
        cfg: &WorkspaceFlowConfig,
        task_repos: &[(String, PathBuf)],
        task_change_id: Option<&str>,
        key: &str,
        actor: &str,
        approve: bool,
        review_dispatch_id: Option<&str>,
    ) -> Result<()> {
        if expected_cfg.flow_bind_gen != cfg.flow_bind_gen
            || expected_cfg.mode != cfg.mode
            || expected_cfg.spec_root != cfg.spec_root
            || expected_cfg.active_change != cfg.active_change
            || expected_cfg.change_id != cfg.change_id
        {
            bail!("工作区审查绑定已变更，未接收任务 #{key} 的审查结论");
        }
        let skey = active_overlay_key(cfg);
        let disk_overlay;
        let overlay = if let Some(overlay) = ws.flow_overlays.get(&skey) {
            overlay
        } else {
            disk_overlay = Self::read_overlay_disk(&self.arbiter_home, workspace_id, &skey);
            &disk_overlay
        };
        let mut matched = overlay.tasks.iter().filter(|t| t.key == key);
        let Some(task) = matched.next() else {
            bail!("任务 #{key} 不存在");
        };
        if matched.next().is_some() {
            bail!("工作区任务 #{key} 有歧义");
        }
        if key.starts_with("STAGE-") || task.status != SwarmTaskStatus::Review
            || is_manual_acceptance_task(task)
            || task.escalated
        {
            bail!(
                "任务 #{key} 已不处于可由外部审查结论裁决的待审查状态（可能已取消回待办、重领、完成或已升级熔断），请在 Arbiter 桌面端人工拍板"
            );
        }
        let expected_rev = task
            .reviewer
            .clone()
            .map(|r| r.trim().trim_start_matches('@').to_string())
            .filter(|r| !r.is_empty());
        let Some(expected_rev) = expected_rev.filter(|_| {
            task.review_dispatch_state == ReviewDispatchState::Delivered
        }) else {
            bail!(
                "任务 #{key} 当前无有效审查投递，请在 Arbiter 桌面端人工拍板，或在看板点击「派发独立审查」生成新投递后再由指定审查终端上报"
            );
        };
        let actor_clean = actor.trim().trim_start_matches('@');
        if is_human_actor(actor_clean) || actor_clean != expected_rev {
            bail!("审查人不匹配：当前有效审查投递指定 @{expected_rev}，拒收 @{actor_clean} 的结论");
        }
        let presented = review_dispatch_id.map(str::trim).filter(|s| !s.is_empty());
        let Some(presented) = presented else {
            bail!("任务 #{key} 缺少审查轮次令牌，拒收结论");
        };
        if task.active_review_dispatch_id.as_deref() != Some(presented) {
            bail!("任务 #{key} 审查轮次令牌不符，拒收旧轮次结论");
        }
        if cfg.mode == FlowMode::Scratch {
            return Ok(());
        }
        let tasks_paths = Self::resolve_tasks_paths_from_repos(cfg, task_repos, task_change_id, true)?;
        let (path, sub_key, repo) = select_task_file_and_key(&tasks_paths, key);
        let path = path.with_context(|| format!("无法唯一定位任务 #{key} 的 tasks.md"))?;
        if (tasks_paths.len() == 1) != repo.is_none() {
            bail!("任务 #{key} 的清单仓库绑定已变化");
        }
        let group = if let Some(repo) = repo {
            if tasks_paths.iter().filter(|(name, _)| name == &repo).count() != 1 {
                bail!("任务 #{key} 的仓库绑定有歧义");
            }
            task.group
                .strip_prefix(&format!("[{repo}] "))
                .with_context(|| format!("任务 #{key} 的分组不匹配仓库绑定"))?
        } else {
            &task.group
        };
        // 通过时同步勾选 tasks.md；打回仅预检
        arbiter_plugin::openspec::check_openspec_review_task(path, sub_key, &task.title, group, approve)
    }

    /// IPC 审查通过入口：复核与消费在同一工作区临界区内完成。
    pub fn flow_approve_task_from_ipc(
        &self,
        workspace_id: Uuid,
        key: &str,
        actor: &str,
        note: Option<String>,
        review_dispatch_id: Option<&str>,
    ) -> Result<(FlowTask, Option<String>)> {
        self.flow_approve_task_inner(workspace_id, key, actor, note, true, review_dispatch_id)
    }

    /// IPC 审查打回入口：复核与消费在同一工作区临界区内完成。
    pub fn flow_reject_task_with_findings_from_ipc(
        &self,
        workspace_id: Uuid,
        key: &str,
        actor: &str,
        reason: String,
        findings: Vec<ReviewFinding>,
        review_dispatch_id: Option<&str>,
    ) -> Result<FlowTask> {
        self.flow_reject_task_inner(
            workspace_id,
            key,
            actor,
            reason,
            findings,
            true,
            review_dispatch_id,
        )
    }

    pub fn flow_approve_task(
        &self,
        workspace_id: Uuid,
        key: &str,
        actor: &str,
        note: Option<String>,
    ) -> Result<(FlowTask, Option<String>)> {
        let _ = self.upgrade_legacy_design_baseline_if_unmodified(workspace_id);
        self.flow_approve_task_inner(workspace_id, key, actor, note, false, None)
    }

    // `from_ipc` 为 true 时走 IPC 审查结论前置复核，桌面应用路径为 false
    fn flow_approve_task_inner(
        &self,
        workspace_id: Uuid,
        key: &str,
        actor: &str,
        note: Option<String>,
        from_ipc: bool,
        review_dispatch_id: Option<&str>,
    ) -> Result<(FlowTask, Option<String>)> {
        let actor_clean = actor.trim().trim_start_matches('@').to_string();
        let expected_cfg = self.workspace_flow_config(workspace_id);
        let (task_repos, task_change_id) = self.workspace_business_repos(workspace_id, &expected_cfg);
        let bug_dir = self.bug_doc_dir(workspace_id, &expected_cfg);
        let biz_repos = self.prelock_business_repos(workspace_id);
        let prompt_dir = self
            .arbiter_home
            .join("workspaces")
            .join(workspace_id.to_string())
            .join("prompts");

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map
            .get_mut(&workspace_id)
            .with_context(|| format!("未找到工作区 {workspace_id}"))?;
        let cfg = if from_ipc {
            self.review_flow_config_locked(workspace_id, ws)?
        } else {
            Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws)
        };
        if from_ipc {
            self.verify_ipc_review_verdict_locked(
                workspace_id, ws, &expected_cfg, &cfg, &task_repos, task_change_id.as_deref(), key, actor, true,
                review_dispatch_id,
            )?;
        }
        let base_heads = collect_base_heads_locked(&biz_repos, ws);
        let skey = active_overlay_key(&cfg);

        let (next_todo_key, task_assignee, drifted_or_stale) = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let task = overlay
                .tasks
                .iter_mut()
                .find(|t| t.key == key)
                .with_context(|| format!("未找到任务 #{key}"))?;
            let note_str = note.map(|s| s.trim().to_string()).unwrap_or_default();
            if !note_str.is_empty() {
                task.note = note_str.clone();
            }
            let now = now_unix_ts();
            let was_task_stale = task.stale;
            task.status = SwarmTaskStatus::Done;
            task.stale = false;
            task.stop_hook_hint = false;
            task.escalated = false;
            for f in &mut task.findings {
                f.resolved = true;
            }
            task.updated_at = now;
            task.history.push(FlowTaskEvent {
                timestamp: now,
                actor: actor_clean.clone(),
                kind: "approved".to_string(),
                note: if note_str.is_empty() {
                    "审查通过".to_string()
                } else {
                    note_str
                },
            });
            let assignee = task.assignee.clone();
            // 修复任务验证通过：关闭关联 Bug 并沉淀回归用例
            for b in overlay
                .bugs
                .iter_mut()
                .filter(|b| b.closed_at.is_none() && b.fix_task_key.as_deref() == Some(key))
            {
                let regression = bug_dir.as_deref().map(|dir| {
                    let case = arbiter_plugin::render_bug_regression_case(
                        b.id,
                        &b.title,
                        b.related_task.as_deref(),
                        b.fix_task_key.as_deref(),
                    );
                    Self::append_bug_regression_case(dir, &case)
                });
                let note = match regression {
                    Some(Err(e)) => format!("验证通过；回归用例追加失败: {e:#}"),
                    _ => "验证通过，已追加回归用例".to_string(),
                };
                b.closed_at = Some(now);
                b.close_reason = Some("验证通过".to_string());
                b.history.push(BugEvent {
                    at: now,
                    action: "closed".to_string(),
                    actor: actor_clean.clone(),
                    note: note.clone(),
                });
                if let Some(dir) = bug_dir.as_deref() {
                    let _ = Self::append_bug_doc_line(dir, b.id, now, "closed", &actor_clean, &note);
                }
            }
            let drifted_or_stale = was_task_stale || has_stale_or_drifted_state(overlay);
            let preferred_ai = assignee.as_deref().filter(|a| !is_human_actor(a));
            let next_key = if drifted_or_stale {
                None
            } else {
                unblocked_next_todo(&overlay.tasks, preferred_ai)
            };
            (next_key, assignee, drifted_or_stale)
        };

        Self::cancel_pending_code_reviews_locked(
            &self.arbiter_home,
            &self.pending_code_reviews,
            workspace_id,
            ws,
            CancelScope::TaskInvalidated {
                change_key: skey.clone(),
                task_key: key.to_string(),
            },
            "任务已审查通过",
        );
        let cloned = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let task = overlay
                .tasks
                .iter_mut()
                .find(|t| t.key == key)
                .with_context(|| format!("未找到任务 #{key}"))?;
            task.clear_review_dispatch();
            let cloned = task.clone();
            let snap = overlay.clone();
            Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
            cloned
        };
        ws.same_task_auto_hops
            .remove(&(skey.clone(), key.to_string()));
        if !ws.circuit_broken {
            ws.auto_hop_count = 0;
        }

        // 验收通过后原子勾选 tasks.md
        if !from_ipc {
            let tasks_paths = Self::resolve_tasks_paths_from_repos(&expected_cfg, &task_repos, task_change_id.as_deref(), false)?;
            update_workspace_task_done_state(&tasks_paths, key, &cloned.title, true);
        }

        let explicit_ai = task_assignee.filter(|a| !is_human_actor(a));
        let mut auto_dispatched = None;
        if cfg.advance_mode == AdvanceMode::Auto
            && !drifted_or_stale
            && !ws.circuit_broken
            && let Some(next_k) = next_todo_key
            && self
                .dispatch_task_locked(
                    &prompt_dir,
                    workspace_id,
                    ws,
                    &next_k,
                    &actor_clean,
                    explicit_ai,
                    &base_heads,
                    None,
                )
                .is_ok()
        {
            auto_dispatched = Some(next_k);
        }

        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok((cloned, auto_dispatched))
    }

    /// 全状态人工标记任务完成（允许 Todo / Doing / Review 直接置为 Done 并勾选 tasks.md，受守卫控制自动续派）
    pub fn flow_manual_complete_task(
        &self,
        workspace_id: Uuid,
        key: &str,
        actor: &str,
        note: Option<String>,
    ) -> Result<(FlowTask, Option<String>)> {
        let _ = self.upgrade_legacy_design_baseline_if_unmodified(workspace_id);
        let actor_clean = actor.trim().trim_start_matches('@').to_string();
        let cfg = self.workspace_flow_config(workspace_id);
        let tasks_paths = self.resolve_workspace_tasks_paths(workspace_id, &cfg);
        let biz_repos = self.prelock_business_repos(workspace_id);
        let prompt_dir = self
            .arbiter_home
            .join("workspaces")
            .join(workspace_id.to_string())
            .join("prompts");

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map
            .get_mut(&workspace_id)
            .with_context(|| format!("未找到工作区 {workspace_id}"))?;
        let base_heads = collect_base_heads_locked(&biz_repos, ws);
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);

        let (next_todo_key, task_assignee, was_stale_or_drifted, still_drifted, task_title) = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let idx = overlay
                .tasks
                .iter()
                .position(|t| t.key == key)
                .with_context(|| format!("未找到任务 #{key}"))?;
            if overlay.tasks[idx].status == SwarmTaskStatus::Done {
                bail!("任务 #{key} 已完成");
            }
            let was_stale_or_drifted =
                overlay.tasks[idx].stale || has_stale_or_drifted_state(overlay);

            let note_str = note.map(|s| s.trim().to_string()).unwrap_or_default();
            let now = now_unix_ts();
            {
                let task = &mut overlay.tasks[idx];
                if !note_str.is_empty() {
                    task.note = note_str.clone();
                }
                task.status = SwarmTaskStatus::Done;
                task.stale = false;
                task.stop_hook_hint = false;
                task.escalated = false;
                for f in &mut task.findings {
                    f.resolved = true;
                }
                task.updated_at = now;
                task.history.push(FlowTaskEvent {
                    timestamp: now,
                    actor: actor_clean.clone(),
                    kind: "manual_completed".to_string(),
                    note: if note_str.is_empty() {
                        "人工标记完成".to_string()
                    } else {
                        note_str
                    },
                });
            }

            let task_title = overlay.tasks[idx].title.clone();
            let assignee = overlay.tasks[idx].assignee.clone();
            let still_drifted = has_stale_or_drifted_state(overlay);
            let preferred_ai = assignee.as_deref().filter(|a| !is_human_actor(a));
            let next_key = if was_stale_or_drifted || still_drifted {
                None
            } else {
                unblocked_next_todo(&overlay.tasks, preferred_ai)
            };
            (
                next_key,
                assignee,
                was_stale_or_drifted,
                still_drifted,
                task_title,
            )
        };

        Self::cancel_pending_code_reviews_locked(
            &self.arbiter_home,
            &self.pending_code_reviews,
            workspace_id,
            ws,
            CancelScope::TaskInvalidated {
                change_key: skey.clone(),
                task_key: key.to_string(),
            },
            "任务已人工标记完成",
        );
        let cloned = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let task = overlay
                .tasks
                .iter_mut()
                .find(|t| t.key == key)
                .with_context(|| format!("未找到任务 #{key}"))?;
            task.clear_review_dispatch();
            let cloned = task.clone();
            let snap = overlay.clone();
            Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
            cloned
        };
        ws.same_task_auto_hops
            .remove(&(skey.clone(), key.to_string()));
        if !ws.circuit_broken {
            ws.auto_hop_count = 0;
        }

        // 人工标记完成后原子勾选 tasks.md
        update_workspace_task_done_state(&tasks_paths, key, &task_title, true);

        let explicit_ai = task_assignee.filter(|a| !is_human_actor(a));
        let mut auto_dispatched = None;
        if cfg.advance_mode == AdvanceMode::Auto
            && !was_stale_or_drifted
            && !still_drifted
            && !ws.circuit_broken
            && let Some(next_k) = next_todo_key
            && self
                .dispatch_task_locked(
                    &prompt_dir,
                    workspace_id,
                    ws,
                    &next_k,
                    &actor_clean,
                    explicit_ai,
                    &base_heads,
                    None,
                )
                .is_ok()
        {
            auto_dispatched = Some(next_k);
        }

        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok((cloned, auto_dispatched))
    }

    pub fn flow_reject_task(
        &self,
        workspace_id: Uuid,
        key: &str,
        actor: &str,
        reason: String,
    ) -> Result<FlowTask> {
        self.flow_reject_task_with_findings(workspace_id, key, actor, reason, Vec::new())
    }

    pub fn flow_reject_task_with_findings(
        &self,
        workspace_id: Uuid,
        key: &str,
        actor: &str,
        reason: String,
        new_findings: Vec<ReviewFinding>,
    ) -> Result<FlowTask> {
        let _ = self.upgrade_legacy_design_baseline_if_unmodified(workspace_id);
        self.flow_reject_task_inner(workspace_id, key, actor, reason, new_findings, false, None)
    }

    fn flow_reject_task_inner(
        &self,
        workspace_id: Uuid,
        key: &str,
        actor: &str,
        reason: String,
        new_findings: Vec<ReviewFinding>,
        from_ipc: bool,
        review_dispatch_id: Option<&str>,
    ) -> Result<FlowTask> {
        let clean_reason = reason.trim().to_string();
        if clean_reason.is_empty() {
            bail!("打回修改必须填写具体修改意见");
        }
        let actor_clean = actor.trim().trim_start_matches('@').to_string();
        let expected_cfg = self.workspace_flow_config(workspace_id);
        let (task_repos, task_change_id) = self.workspace_business_repos(workspace_id, &expected_cfg);
        let biz_repos = self.prelock_business_repos(workspace_id);

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map
            .get_mut(&workspace_id)
            .with_context(|| format!("未找到工作区 {workspace_id}"))?;
        let cfg = if from_ipc {
            self.review_flow_config_locked(workspace_id, ws)?
        } else {
            Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws)
        };
        if from_ipc {
            self.verify_ipc_review_verdict_locked(
                workspace_id, ws, &expected_cfg, &cfg, &task_repos, task_change_id.as_deref(), key, actor, false,
                review_dispatch_id,
            )?;
        }
        let skey = active_overlay_key(&cfg);
        let fallback_target = Self::resolve_stage_agent_locked(
            &self.arbiter_home,
            ws,
            &cfg,
            StageSlot::Implement,
            Some(&actor_clean),
        );
        let alive_agents: HashSet<String> = ws
            .terminals
            .iter()
            .filter(|t| {
                t.is_alive()
                    && t.provider_id != "shell"
                    && !is_human_actor(&t.agent_name)
                    && t.phase_tag()
                        .as_deref()
                        .and_then(StageSlot::from_tag)
                        == Some(StageSlot::Implement)
            })
            .map(|t| t.agent_name.clone())
            .collect();
        let git_dirs = merge_handoff_git_dirs(&biz_repos, ws);

        let (rework_target, rework_msg, escalated_now, task_title) = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let task = overlay
                .tasks
                .iter_mut()
                .find(|t| t.key == key)
                .with_context(|| format!("未找到任务 #{key}"))?;
            let now = now_unix_ts();
            task.review_rounds += 1;
            let hit_escalation = !is_human_actor(&actor_clean)
                && task.review_rounds > cfg.max_auto_review_rounds.max(1);
            task.status = if hit_escalation {
                SwarmTaskStatus::Review
            } else {
                SwarmTaskStatus::Doing
            };
            task.escalated = hit_escalation;
            task.note = clean_reason.clone();
            task.stop_hook_hint = false;
            task.updated_at = now;
            for f in new_findings {
                task.findings.push(f);
            }
            task.history.push(FlowTaskEvent {
                timestamp: now,
                actor: actor_clean.clone(),
                kind: if hit_escalation {
                    "review_escalated".to_string()
                } else {
                    "rejected".to_string()
                },
                note: clean_reason.clone(),
            });
            let target = task
                .assignee
                .as_deref()
                .map(|a| a.trim().trim_start_matches('@').to_string())
                .filter(|a| !a.is_empty() && a != &actor_clean && alive_agents.contains(a))
                .or(fallback_target);
            let handoff_path = write_handoff_packet(
                &self.arbiter_home,
                workspace_id,
                &format!("rework-{}-r{}", sanitize_key(key), task.review_rounds),
                &format!("返工修改 · #{} {}", task.key, task.title),
                &cfg,
                task,
                &git_dirs,
                &format!("打回人: @{actor_clean}\n修改意见:\n{clean_reason}"),
            );
            let handoff_hint = handoff_path
                .as_ref()
                .map(|p| format!("\n结构化交接包: `{}`", p.display()))
                .unwrap_or_default();
            let spec_hint = match (cfg.spec_root.as_ref(), cfg.active_change.as_deref()) {
                (Some(r), Some(c)) if cfg.mode != FlowMode::Scratch => format!(
                    "\n参考规范: `{}`",
                    r.join("openspec").join("changes").join(c).display()
                ),
                _ => String::new(),
            };
            let msg = format!(
                "[Spec 任务打回修改 · #{key} · 第 {} 轮] {}\n> **规则优先级声明**：用户全局规则与仓库规则优先级高于 Arbiter 内置流程模板；未明确要求时不新增测试类、不执行测试方法、编译默认跳过测试。\n审查意见（来自 @{actor_clean}）：\n{clean_reason}{spec_hint}{handoff_hint}\n请修正并完成编译与静态校验后重新执行：`arbiter-ctl spec submit {key} \"修复说明\"`",
                task.review_rounds, task.title
            );
            let task_title = task.title.clone();
            mark_passed_command_checks_stale(overlay);
            (target, msg, hit_escalation, task_title)
        };

        Self::cancel_pending_code_reviews_locked(
            &self.arbiter_home,
            &self.pending_code_reviews,
            workspace_id,
            ws,
            CancelScope::TaskInvalidated {
                change_key: skey.clone(),
                task_key: key.to_string(),
            },
            "任务已打回修改",
        );
        let cloned = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let task = overlay
                .tasks
                .iter_mut()
                .find(|t| t.key == key)
                .with_context(|| format!("未找到任务 #{key}"))?;
            task.clear_review_dispatch();
            let cloned = task.clone();
            let snap = overlay.clone();
            Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
            cloned
        };

        // 打回时若 tasks.md 已被提前勾选，自动还原为 [ ]
        if !from_ipc {
            let tasks_paths = Self::resolve_tasks_paths_from_repos(&expected_cfg, &task_repos, task_change_id.as_deref(), false)?;
            update_workspace_task_done_state(&tasks_paths, key, &task_title, false);
        }

        if escalated_now {
            let from_label = format_actor_label(&ws.terminals, &actor_clean);
            let to_label = format_actor_label(&ws.terminals, "user");
            Self::append_timeline_disk(
                &self.arbiter_home,
                &mut ws.timeline,
                TimelineEvent {
                    timestamp: now_unix_ts(),
                    workspace_id,
                    from: actor_clean,
                    to: "user".to_string(),
                    from_label,
                    to_label,
                    kind: "review_escalated".to_string(),
                    summary: format!("任务 #{key} 已超过自动审查轮次上限，等待人工裁决"),
                },
            );
        } else if let Some(target) = rework_target {
            let is_human = is_human_actor(&actor_clean);
            if is_human {
                Self::reset_auto_hop_locked(&self.arbiter_home, workspace_id, ws);
                let _ = Self::deliver_or_enqueue_locked(&self.arbiter_home,
                    workspace_id,
                    ws,
                    &target,
                    &actor_clean,
                    rework_msg,
                    "rework_handoff",
                    false,
                );
            } else {
                let hop_key = (skey.clone(), key.to_string());
                let same_hops = ws.same_task_auto_hops.entry(hop_key).or_insert(0);
                *same_hops += 1;
                if *same_hops >= MAX_SAME_TASK_REJECT_HOPS {
                    let reason_msg = format!(
                        "任务 #{key} 同任务自动打回已达 {MAX_SAME_TASK_REJECT_HOPS} 次上限，触发工作区熔断"
                    );
                    Self::trigger_circuit_break_locked(
                        &self.arbiter_home,
                        &self.pending_code_reviews,
                        workspace_id,
                        ws,
                        &reason_msg,
                    );
                    let from_label = format_actor_label(&ws.terminals, &actor_clean);
                    Self::append_timeline_disk(
                        &self.arbiter_home,
                        &mut ws.timeline,
                        TimelineEvent {
                            timestamp: now_unix_ts(),
                            workspace_id,
                            from: actor_clean,
                            to: "board".to_string(),
                            from_label,
                            to_label: Some("看板".to_string()),
                            kind: "review_pending_undelivered".to_string(),
                            summary: reason_msg,
                        },
                    );
                } else {
                    let _ = Self::deliver_or_enqueue_locked(&self.arbiter_home,
                        workspace_id,
                        ws,
                        &target,
                        &actor_clean,
                        rework_msg,
                        "rework_handoff",
                        true,
                    );
                }
            }
        }

        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(cloned)
    }

    /// 人工裁决超轮次升级任务（通过或清空升级状态继续返工）
    pub fn flow_resolve_escalation(
        &self,
        workspace_id: Uuid,
        key: &str,
        approve: bool,
    ) -> Result<FlowTask> {
        if approve {
            let (t, _) = self.flow_approve_task(workspace_id, key, "user", Some("人工裁决通过".to_string()))?;
            return Ok(t);
        }
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        Self::cancel_pending_code_reviews_locked(
            &self.arbiter_home,
            &self.pending_code_reviews,
            workspace_id,
            ws,
            CancelScope::TaskInvalidated {
                change_key: skey.clone(),
                task_key: key.to_string(),
            },
            "人工裁决重置任务状态",
        );
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let task = overlay
            .tasks
            .iter_mut()
            .find(|t| t.key == key)
            .with_context(|| format!("未找到任务 #{key}"))?;
        task.escalated = false;
        task.review_rounds = 0;
        task.status = SwarmTaskStatus::Doing;
        task.clear_review_dispatch();
        task.updated_at = now_unix_ts();
        let cloned = task.clone();
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        ws.same_task_auto_hops
            .remove(&(skey, key.to_string()));
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(cloned)
    }

    /// 发起需求中途变更：递增修订号、记录修订历史，并自动唤醒在线规划终端做增量调整
    pub fn flow_amend_requirement(
        &self,
        workspace_id: Uuid,
        reason: String,
        actor: &str,
    ) -> Result<u32> {
        self.flow_amend_requirement_ex(workspace_id, reason, actor, false, None)
    }

    /// 发起需求中途变更（支持仅更新 proposal 的两段式变更，标脏相关任务但不向无关终端广播）
    pub fn flow_amend_requirement_ex(
        &self,
        workspace_id: Uuid,
        reason: String,
        actor: &str,
        only_proposal: bool,
        new_proposal_version: Option<u32>,
    ) -> Result<u32> {
        let _ = self.upgrade_legacy_design_baseline_if_unmodified(workspace_id);
        let clean_reason = reason.trim().to_string();
        if clean_reason.is_empty() {
            bail!("需求变更说明不能为空");
        }
        let actor_clean = actor.trim().trim_start_matches('@').to_string();
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let mut cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let next_rev = cfg.revision.max(1) + 1;
        let now = now_unix_ts();

        let skey = active_overlay_key(&cfg);
        let next_pv = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let next_pv =
                new_proposal_version.unwrap_or_else(|| overlay.proposal_version.max(1) + 1);
            overlay.proposal_version = next_pv;
            if overlay.design_synced_version == 0 {
                overlay.design_synced_version = next_pv.saturating_sub(1).max(1);
            }
            for t in &mut overlay.tasks {
                if matches!(t.status, SwarmTaskStatus::Doing | SwarmTaskStatus::Review) {
                    t.stale = true;
                }
            }
            for ck in &mut overlay.checks {
                if ck.kind == FlowCheckKind::Command && ck.status == FlowCheckStatus::Passed {
                    ck.status = FlowCheckStatus::Stale;
                }
            }
            if cfg.mode != FlowMode::Scratch
                && let Some(root) = cfg.spec_root.as_ref()
                && let Some(chg) = cfg
                    .active_change
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                && let Ok(content) = fs::read_to_string(
                    root.join("openspec")
                        .join("changes")
                        .join(chg)
                        .join("proposal.md"),
                )
            {
                overlay.last_drift_alert_sha256 = Some(compute_sha256_hex(&content));
            }
            let snap = overlay.clone();
            Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
            next_pv
        };

        cfg.revision = next_rev;
        cfg.amendments.push(SpecAmendment {
            revision: next_rev,
            timestamp: now,
            actor: actor_clean.clone(),
            reason: clean_reason.clone(),
            only_proposal,
            proposal_version: next_pv,
            source_bug_ids: Vec::new(),
        });
        cfg.decisions.push(DecisionEntry {
            timestamp: now,
            actor: actor_clean.clone(),
            content: format!("[Rev {next_rev}] {clean_reason}"),
        });
        ws.flow_config = Some(cfg.clone());
        self.save_flow_config_disk(workspace_id, &cfg);
        write_decisions_disk(&self.arbiter_home, workspace_id, &cfg.decisions);

        let from_label = format_actor_label(&ws.terminals, &actor_clean);
        let to_label = format_actor_label(&ws.terminals, "all");
        Self::append_timeline_disk(
            &self.arbiter_home,
            &mut ws.timeline,
            TimelineEvent {
                timestamp: now,
                workspace_id,
                from: actor_clean.clone(),
                to: "all".to_string(),
                from_label,
                to_label,
                kind: "spec_amend".to_string(),
                summary: format!("Rev {next_rev}: {clean_reason}"),
            },
        );

        let is_human = is_human_actor(&actor_clean);
        if is_human {
            Self::reset_auto_hop_locked(&self.arbiter_home, workspace_id, ws);
        }

        if !only_proposal {
            let exclude = (!is_human).then_some(actor_clean.as_str());
            if let Some(planner) = Self::resolve_stage_agent_locked(
                &self.arbiter_home,
                ws,
                &cfg,
                StageSlot::Planning,
                exclude,
            ) {
                let spec_hint = match (cfg.spec_root.as_ref(), cfg.active_change.as_deref()) {
                    (Some(r), Some(c)) if cfg.mode != FlowMode::Scratch => format!(
                        "\n规范目录: `{}`",
                        r.join("openspec").join("changes").join(c).display()
                    ),
                    _ => String::new(),
                };
                let msg = format!(
                    "[需求中途变更 · Rev {next_rev} · 来自 @{actor_clean}]\n变更内容：\n{clean_reason}{spec_hint}\n\n请基于当前已有代码和已完成任务做**增量修订**：\n1. 更新 proposal.md / design.md（保留未受影响部分）；\n2. 更新 tasks.md：不受影响的已勾选任务保持 `[x]`，仅对受影响任务执行 `arbiter-ctl spec reopen <task-key> \"变更原因\"` 重开，或用 `arbiter-ctl spec add \"新任务\"` 追加新任务；\n3. 完成后执行 `arbiter-ctl spec validate` 验证，并通过 `arbiter-ctl spec sync-design` 闭合方案与需求基线同步状态。"
                );
                let _ = Self::deliver_or_enqueue_locked(&self.arbiter_home,
                    workspace_id,
                    ws,
                    &planner,
                    &actor_clean,
                    msg,
                    "spec_amend",
                    !is_human,
                );
            }
        }

        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(next_rev)
    }

    fn resolve_safe_baseline_snapshot_path(
        ws_dir: &Path,
        skey: &str,
        snapshot_rel_path: &str,
    ) -> Result<PathBuf> {
        let rel = snapshot_rel_path.trim();
        if rel.is_empty() {
            return Ok(ws_dir.join(format!("flows/{skey}-proposal-baseline.md")));
        }
        let rel_path = Path::new(rel);
        if rel_path.is_absolute() {
            bail!("非法的基线快照相对路径: {rel}");
        }
        let mut clean = PathBuf::new();
        for comp in rel_path.components() {
            match comp {
                Component::Normal(part) => clean.push(part),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    bail!("非法的基线快照相对路径: {rel}");
                }
            }
        }
        if clean.as_os_str().is_empty() {
            bail!("非法的基线快照相对路径: {rel}");
        }
        Ok(ws_dir.join(clean))
    }

    fn write_proposal_baseline_snapshot(
        arbiter_home: &Path,
        ws_id: Uuid,
        skey: &str,
        baseline: &mut ProposalBaseline,
        snapshot_content: &str,
    ) -> Result<()> {
        if baseline.snapshot_rel_path.trim().is_empty() {
            baseline.snapshot_rel_path = format!("flows/{skey}-proposal-baseline.md");
        }
        let ws_dir = arbiter_home.join("workspaces").join(ws_id.to_string());
        let snap_path =
            Self::resolve_safe_baseline_snapshot_path(&ws_dir, skey, &baseline.snapshot_rel_path)?;
        if let Some(parent) = snap_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&snap_path, snapshot_content)?;
        Ok(())
    }

    /// 读取当前活跃 Overlay 快照
    pub fn flow_get_overlay(&self, workspace_id: Uuid) -> FlowRuntimeOverlay {
        let Ok(mut map) = self.workspaces.lock() else {
            return FlowRuntimeOverlay::default();
        };
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey).clone()
    }

    pub fn flow_set_pending_amend_explore(
        &self,
        workspace_id: Uuid,
        expected_change: &str,
        pending: Option<crate::flow::PendingAmendExplore>,
    ) -> Result<()> {
        let mut map = self
            .workspaces
            .lock()
            .map_err(|error| anyhow::anyhow!("Hub 锁异常: {error}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        anyhow::ensure!(
            cfg.active_change.as_deref() == Some(expected_change),
            "当前变更已切换，无法保存影响探索上下文"
        );
        let key = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &key);
        let mut updated = overlay.clone();
        updated.pending_amend_explore = pending;
        Self::write_overlay_disk(&self.arbiter_home, workspace_id, &key, &updated)?;
        *overlay = updated;
        drop(map);
        self.notify_ui();
        Ok(())
    }

    /// 持久化 Proposal 基线与正文快照
    pub fn flow_set_proposal_baseline(
        &self,
        workspace_id: Uuid,
        mut baseline: ProposalBaseline,
        snapshot_content: &str,
    ) -> Result<()> {
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        Self::write_proposal_baseline_snapshot(
            &self.arbiter_home,
            workspace_id,
            &skey,
            &mut baseline,
            snapshot_content,
        )?;
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        if overlay.proposal_version == 0 {
            overlay.proposal_version = baseline.version;
        }
        overlay.proposal_baseline = Some(baseline);
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(())
    }

    /// 读取 Proposal 基线快照正文
    pub fn flow_read_proposal_baseline_snapshot(&self, workspace_id: Uuid) -> Option<String> {
        let mut map = self.workspaces.lock().ok()?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let rel = overlay
            .proposal_baseline
            .as_ref()
            .map(|b| b.snapshot_rel_path.trim().to_string())
            .unwrap_or_default();
        drop(map);

        let ws_dir = self
            .arbiter_home
            .join("workspaces")
            .join(workspace_id.to_string());
        let snap_path = Self::resolve_safe_baseline_snapshot_path(&ws_dir, &skey, &rel).ok()?;
        fs::read_to_string(&snap_path).ok()
    }

    /// 更新 Proposal 版本号，并在发生漂移时按需标脏任务与命令自检项
    pub fn flow_mark_proposal_version(
        &self,
        workspace_id: Uuid,
        proposal_version: u32,
        mark_stale_if_drifted: bool,
    ) -> Result<()> {
        let _ = self.upgrade_legacy_design_baseline_if_unmodified(workspace_id);
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        overlay.proposal_version = proposal_version;
        if mark_stale_if_drifted && is_proposal_design_drifted(overlay) {
            for t in &mut overlay.tasks {
                if matches!(t.status, SwarmTaskStatus::Doing | SwarmTaskStatus::Review) {
                    t.stale = true;
                }
            }
            for ck in &mut overlay.checks {
                if ck.kind == FlowCheckKind::Command && ck.status == FlowCheckStatus::Passed {
                    ck.status = FlowCheckStatus::Stale;
                }
            }
        }
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(())
    }

    /// 标记 Proposal 正文发生外部内容漂移（按 SHA-256 去重记录时间线并标脏任务，不向终端广播）
    pub fn flow_mark_proposal_content_drifted(
        &self,
        workspace_id: Uuid,
        current_sha256: &str,
        current_version: u32,
        summary_hint: Option<&str>,
    ) -> Result<bool> {
        let _ = self.upgrade_legacy_design_baseline_if_unmodified(workspace_id);
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);

        let (already_alerted, next_pv, dirty_overlay) = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let already = overlay.last_drift_alert_sha256.as_deref() == Some(current_sha256);
            let mut dirty = false;
            if !overlay.proposal_content_drifted {
                overlay.proposal_content_drifted = true;
                dirty = true;
            }
            if current_version > overlay.proposal_version {
                overlay.proposal_version = current_version;
                dirty = true;
            }
            for t in &mut overlay.tasks {
                if matches!(t.status, SwarmTaskStatus::Doing | SwarmTaskStatus::Review) && !t.stale
                {
                    t.stale = true;
                    dirty = true;
                }
            }
            for ck in &mut overlay.checks {
                if ck.kind == FlowCheckKind::Command && ck.status == FlowCheckStatus::Passed {
                    ck.status = FlowCheckStatus::Stale;
                    dirty = true;
                }
            }
            if !already {
                overlay.last_drift_alert_sha256 = Some(current_sha256.to_string());
                dirty = true;
            }
            if dirty {
                let snap = overlay.clone();
                Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
            }
            (already, overlay.proposal_version, dirty)
        };

        if already_alerted {
            if dirty_overlay {
                self.mark_workspace_spec_dirty_locked(workspace_id, ws);
            }
            drop(map);
            if dirty_overlay {
                self.notify_ui();
            }
            return Ok(false);
        }

        let now = now_unix_ts();
        let hint = summary_hint
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("检测到 proposal.md 内容发生外部变更");

        let from_label = format_actor_label(&ws.terminals, "system");
        let to_label = format_actor_label(&ws.terminals, "all");
        Self::append_timeline_disk(
            &self.arbiter_home,
            &mut ws.timeline,
            TimelineEvent {
                timestamp: now,
                workspace_id,
                from: "system".to_string(),
                to: "all".to_string(),
                from_label,
                to_label,
                kind: "proposal_drift".to_string(),
                summary: format!("Proposal v{next_pv} 内容漂移: {hint}"),
            },
        );

        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(true)
    }

    /// 设置技术方案同步进行中标记（派发重算时置 true，闭合时清 false）
    pub fn flow_set_design_sync_in_progress(
        &self,
        workspace_id: Uuid,
        in_progress: bool,
    ) -> Result<()> {
        if in_progress {
            let _ = self.upgrade_legacy_design_baseline_if_unmodified(workspace_id);
        }
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        overlay.design_sync_in_progress = in_progress;
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(())
    }

    /// 按变更精确锁定设置 `design_sync_in_progress`（`active_overlay_key` 失配时静默跳过）
    pub fn flow_set_design_sync_in_progress_for_change(
        &self,
        workspace_id: Uuid,
        expected_change_key: &str,
        in_progress: bool,
    ) -> Result<bool> {
        if in_progress {
            let _ = self.upgrade_legacy_design_baseline_if_unmodified(workspace_id);
        }
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        if active_overlay_key(&cfg) != expected_change_key {
            return Ok(false);
        }
        let overlay = Self::ensure_overlay_locked(
            &self.arbiter_home,
            workspace_id,
            ws,
            expected_change_key,
        );
        overlay.design_sync_in_progress = in_progress;
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, expected_change_key, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(true)
    }

    /// 标记技术方案已同步至指定需求版本，可选更新基线快照并清理 stale/漂移标记
    pub fn flow_mark_design_synced(
        &self,
        workspace_id: Uuid,
        synced_version: u32,
        baseline: Option<(ProposalBaseline, String)>,
        clear_stale_tasks: bool,
    ) -> Result<()> {
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let mut prepared_baseline = baseline;
        if let Some((ref mut bl, ref snapshot_content)) = prepared_baseline {
            Self::write_proposal_baseline_snapshot(
                &self.arbiter_home,
                workspace_id,
                &skey,
                bl,
                snapshot_content,
            )?;
        }
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        if overlay.proposal_version < synced_version {
            overlay.proposal_version = synced_version;
        }
        overlay.design_synced_version = synced_version;
        overlay.proposal_content_drifted = false;
        overlay.design_sync_in_progress = false;
        overlay.last_drift_alert_sha256 = None;
        if let Some((bl, _)) = prepared_baseline {
            overlay.proposal_baseline = Some(bl);
        }
        if clear_stale_tasks {
            for t in &mut overlay.tasks {
                t.stale = false;
            }
        }
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(())
    }

    fn resolve_active_proposal_path(
        &self,
        workspace_id: Uuid,
        cfg: &WorkspaceFlowConfig,
        allow_missing_file: bool,
    ) -> Result<(String, PathBuf, PathBuf)> {
        if cfg.mode == FlowMode::Scratch {
            bail!("临时任务模式无对应 OpenSpec Proposal 文档");
        }
        let root = cfg
            .spec_root
            .as_ref()
            .context("当前工作区未绑定规范根目录")?
            .clone();
        let chg = cfg
            .active_change
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .context("当前工作区未绑定 OpenSpec 变更")?
            .to_string();

        let primary = root
            .join("openspec")
            .join("changes")
            .join(&chg)
            .join("proposal.md");
        if primary.is_file() {
            return Ok((chg, root, primary));
        }

        let (biz_repos, chg_id) = self.workspace_business_repos(workspace_id, cfg);
        if let Some(sub_prop) = biz_repos.into_iter().find_map(|(_, rpath)| {
            find_subrepo_change_dir(&rpath, &chg, chg_id.as_deref())
                .map(|d| d.join("proposal.md"))
                .filter(|p| p.is_file())
        }) {
            return Ok((chg, root, sub_prop));
        }

        if allow_missing_file && primary.parent().is_some_and(|p| p.is_dir()) {
            return Ok((chg, root, primary));
        }
        bail!("未找到变更 `{chg}` 的 proposal.md: {}", primary.display())
    }

    fn collect_design_repo_change_dirs(
        &self,
        workspace_id: Uuid,
        cfg: &WorkspaceFlowConfig,
        root: &Path,
        chg: &str,
    ) -> Vec<(String, PathBuf)> {
        let (biz_repos, chg_id) = self.workspace_business_repos(workspace_id, cfg);
        let mut repo_change_dirs: Vec<(String, PathBuf)> = Vec::new();
        for (rname, rpath) in &biz_repos {
            let sub_dir = resolve_subrepo_change_dir(rpath, chg, chg_id.as_deref());
            if sub_dir.is_dir() {
                repo_change_dirs.push((rname.clone(), sub_dir));
            }
        }
        let main_dir = root.join("openspec").join("changes").join(chg);
        if main_dir.is_dir()
            && !repo_change_dirs
                .iter()
                .any(|(_, d)| paths_equal(d, &main_dir))
        {
            let root_name = root
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("SpecHub")
                .to_string();
            repo_change_dirs.push((root_name, main_dir));
        }
        repo_change_dirs
    }

    /// 静默将旧版设计文档基线指纹升级为新版 `v2:` 指纹（不递增 `design_revision`、不清挑刺、不翻校验快照）
    pub fn flow_upgrade_design_docs_sha256_baseline(
        &self,
        workspace_id: Uuid,
        change_key: &str,
        new_sha256: &str,
    ) -> Result<bool> {
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        if active_overlay_key(&cfg) != change_key {
            return Ok(false);
        }
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, change_key);
        if !overlay
            .design_docs_sha256
            .as_deref()
            .is_some_and(is_legacy_design_docs_fingerprint)
        {
            return Ok(false);
        }
        overlay.design_docs_sha256 = Some(new_sha256.to_string());
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, change_key, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        Ok(true)
    }

    /// 锁外检测并静默升级未改方案文档的旧版设计文档基线（严禁持 `self.workspaces` 锁调用）
    pub(crate) fn upgrade_legacy_design_baseline_if_unmodified(&self, workspace_id: Uuid) -> bool {
        let (cfg, skey, prev_sha_opt) = {
            let Ok(mut map) = self.workspaces.lock() else {
                return false;
            };
            let ws = map.entry(workspace_id).or_default();
            let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
            if cfg.mode == FlowMode::Scratch {
                return false;
            }
            let skey = active_overlay_key(&cfg);
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let prev_sha_opt = overlay.design_docs_sha256.clone();
            if !prev_sha_opt
                .as_deref()
                .is_some_and(is_legacy_design_docs_fingerprint)
            {
                return false;
            }
            (cfg, skey, prev_sha_opt)
        };

        let Some(root) = cfg.spec_root.as_ref() else {
            return false;
        };
        let Some(chg) = cfg
            .active_change
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return false;
        };
        let repo_change_dirs = self.collect_design_repo_change_dirs(workspace_id, &cfg, root, chg);
        let legacy_sha = prev_sha_opt
            .as_deref()
            .and_then(|prev| compute_matching_legacy_design_docs_sha256(&repo_change_dirs, prev));
        if legacy_sha != prev_sha_opt {
            return false;
        }
        let Some(v3_sha) = compute_design_docs_sha256(&repo_change_dirs) else {
            return false;
        };

        let Ok(mut map) = self.workspaces.lock() else {
            return false;
        };
        let ws = map.entry(workspace_id).or_default();
        let cfg_now = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        if cfg_now.mode == FlowMode::Scratch || active_overlay_key(&cfg_now) != skey {
            return false;
        }
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        if overlay.design_docs_sha256 != prev_sha_opt {
            return false;
        }
        overlay.design_docs_sha256 = Some(v3_sha);
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        true
    }

    /// 从磁盘当前 proposal.md 读取内容与 SHA-256，以 ProposalBaseline 为真相源维护版本、更新基线并闭合方案同步状态
    pub fn flow_sync_design_from_disk(&self, workspace_id: Uuid, actor: &str) -> Result<u32> {
        let cfg = self.workspace_flow_config(workspace_id);
        if cfg.mode == FlowMode::Scratch {
            bail!("临时任务模式无需执行方案同步");
        }
        let (chg, root, proposal_path) =
            self.resolve_active_proposal_path(workspace_id, &cfg, false)?;
        let bug_dir = self.bug_doc_dir(workspace_id, &cfg);

        let content = fs::read_to_string(&proposal_path)
            .with_context(|| format!("读取 proposal.md 失败: {}", proposal_path.display()))?;
        let header_version = parse_proposal_version_header(&content).version.max(1);
        let sha256 = compute_sha256_hex(&content);
        let git_commit = std::process::Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["rev-parse", "--short", "HEAD"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty());

        let actor_clean = actor.trim().trim_start_matches('@');
        let actor_display = if actor_clean.is_empty() {
            "agent"
        } else {
            actor_clean
        };

        let repo_change_dirs = self.collect_design_repo_change_dirs(workspace_id, &cfg, &root, &chg);
        let next_design_sha256 = compute_design_docs_sha256(&repo_change_dirs);
        let legacy_prev_sha = {
            let mut map = self
                .workspaces
                .lock()
                .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
            let ws = map.entry(workspace_id).or_default();
            let cfg_cur = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
            let skey_cur = active_overlay_key(&cfg_cur);
            let overlay =
                Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey_cur);
            overlay
                .design_docs_sha256
                .clone()
                .filter(|s| is_legacy_design_docs_fingerprint(s))
        };
        let legacy_design_sha256 = legacy_prev_sha
            .as_deref()
            .and_then(|prev| compute_matching_legacy_design_docs_sha256(&repo_change_dirs, prev));
        let md_tasks = self.parse_all_workspace_tasks(workspace_id, &cfg);
        let biz_repos_for_handoff = self.prelock_business_repos(workspace_id);

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let bound_source_bug_ids: HashSet<u32> = cfg
            .amendments
            .iter()
            .flat_map(|a| a.source_bug_ids.iter().copied())
            .collect();
        let amendments_len = cfg.amendments.len() as u32;
        let cfg_rev = cfg.revision.max(1);
        let external_code_review = cfg.external_code_review;
        let terminals = &ws.terminals;
        let default_rev = external_code_review
            .then(|| Self::resolve_code_review_agent_locked(terminals, &skey, None))
            .flatten();

        let (current_version, prev_version) = {
            let overlay = ws
                .flow_overlays
                .entry(skey.clone())
                .or_insert_with(|| Self::load_overlay_disk(&self.arbiter_home, workspace_id, &skey));
            let prev_ver = overlay.proposal_version;
            let next_ver = if let Some(bl) = overlay.proposal_baseline.as_ref() {
                let base_ver = overlay.proposal_version.max(bl.version).max(1);
                if bl.content_sha256 != sha256 {
                    if overlay.proposal_version > bl.version
                        && overlay.proposal_version > overlay.design_synced_version
                    {
                        overlay.proposal_version
                    } else {
                        base_ver + 1
                    }
                } else {
                    base_ver
                }
            } else if overlay.proposal_content_drifted
                && overlay.design_synced_version > 0
                && overlay.proposal_version <= overlay.design_synced_version
            {
                overlay.design_synced_version + 1
            } else {
                overlay.proposal_version.max(1)
            };
            (next_ver.max(header_version), prev_ver)
        };

        let mut baseline = ProposalBaseline {
            content_sha256: sha256,
            version: current_version,
            git_commit,
            recorded_at: now_unix_ts(),
            snapshot_rel_path: String::new(),
        };
        Self::write_proposal_baseline_snapshot(
            &self.arbiter_home,
            workspace_id,
            &skey,
            &mut baseline,
            &content,
        )?;

        let overlay = ws
            .flow_overlays
            .entry(skey.clone())
            .or_insert_with(|| Self::load_overlay_disk(&self.arbiter_home, workspace_id, &skey));
        overlay.proposal_version = current_version;
        overlay.design_synced_version = current_version;
        overlay.proposal_content_drifted = false;
        overlay.design_sync_in_progress = false;
        overlay.last_drift_alert_sha256 = None;
        overlay.proposal_baseline = Some(baseline);
        if current_version > prev_version {
            overlay.auto_critic_replan_rounds = 0;
        }

        let design_changed = match next_design_sha256 {
            None => false,
            Some(next_v3_sha) => {
                if overlay.design_docs_sha256.as_deref() == Some(next_v3_sha.as_str()) {
                    false
                } else if overlay
                    .design_docs_sha256
                    .as_deref()
                    .is_some_and(is_legacy_design_docs_fingerprint)
                {
                    let unchanged_legacy =
                        legacy_design_sha256.as_deref() == overlay.design_docs_sha256.as_deref();
                    overlay.design_docs_sha256 = Some(next_v3_sha);
                    !unchanged_legacy
                } else {
                    overlay.design_docs_sha256 = Some(next_v3_sha);
                    true
                }
            }
        };
        if design_changed {
            overlay.design_revision += 1;
            overlay.design_critic_reviewed_version = None;
            overlay.design_critic_reviewed_design_rev = None;
            if let Some(snap) = overlay.validate_snapshot.as_mut()
                && snap.docs_sha256.is_none()
            {
                snap.fingerprint = if snap.fingerprint == 0 { 1 } else { 0 };
            }
        }
        overlay.pending_auto_critic_key = Some((current_version, overlay.design_revision));
        Self::sanitize_overlay_reviewers_locked(
            terminals,
            external_code_review,
            false,
            &skey,
            overlay,
        );
        let mut dispatch_ids = HashMap::new();
        let (intercepted_keys, intercepted_pairs, revert_pairs): (
            Vec<String>,
            Vec<(String, String)>,
            Vec<(String, String)>,
        ) = if let Some(items) = md_tasks.as_deref() {
            let outcome = merge_openspec_tasks_with_review_reservation(
                items,
                overlay,
                default_rev.as_deref(),
                cfg_rev,
                external_code_review,
                |key, preferred| {
                        dispatch_ids.insert(
                            key.to_string(),
                            (Uuid::new_v4().to_string(), preferred.map(str::to_string)),
                        );
                        true
                    },
            );
            overlay.tasks_synced_design_rev = overlay.design_revision;
            let lookup_pairs = |keys: &[String]| -> Vec<(String, String)> {
                keys.iter()
                    .filter_map(|k| {
                        overlay
                            .tasks
                            .iter()
                            .find(|t| t.key == *k)
                            .map(|t| (t.key.clone(), t.title.clone()))
                    })
                    .collect()
            };
            (
                outcome.newly_intercepted.clone(),
                lookup_pairs(&outcome.newly_intercepted),
                lookup_pairs(&outcome.revert_done_keys),
            )
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };
        for t in &mut overlay.tasks {
            t.stale = false;
        }
        let now = now_unix_ts();
        for b in overlay.bugs.iter_mut().filter(|b| {
            if !b.revision_pending || b.closed_at.is_some() {
                return false;
            }
            let Some(triage) = b.triage.as_ref().filter(|t| t.confirmed) else {
                return false;
            };
            match triage.kind {
                BugKind::Design => b.revision_dispatched_at.is_some(),
                BugKind::Requirement => {
                    matches!(
                        b.req_change_status,
                        Some(
                            BugReqChangeStatus::LocalAmending
                                | BugReqChangeStatus::ProposalSynced
                        )
                    ) && (b.revision_dispatched_at.is_some()
                        || bound_source_bug_ids.contains(&b.id))
                }
                BugKind::Impl | BugKind::Invalid => false,
            }
        }) {
            b.revision_pending = false;
            if b.triage
                .as_ref()
                .is_some_and(|t| t.kind == BugKind::Requirement)
            {
                if b.req_change_status == Some(BugReqChangeStatus::LocalAmending) {
                    b.req_change_status = Some(BugReqChangeStatus::ProposalSynced);
                }
                if b.linked_proposal_version.is_none() {
                    b.linked_proposal_version = Some(current_version);
                }
                if b.linked_amendment_rev.is_none() && amendments_len > 0 {
                    b.linked_amendment_rev = Some(amendments_len);
                }
            }
            b.history.push(BugEvent {
                at: now,
                action: "revision_synced".to_string(),
                actor: actor_display.to_string(),
                note: "方案已同步，转入修复".to_string(),
            });
            if let Some(dir) = bug_dir.as_deref() {
                let _ = Self::append_bug_doc_line(dir, b.id, now, "revision_synced", actor_display, "方案已同步，转入修复");
            }
        }
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);

        let from_label = format_actor_label(&ws.terminals, actor_display);
        let to_label = format_actor_label(&ws.terminals, "all");
        Self::append_timeline_disk(
            &self.arbiter_home,
            &mut ws.timeline,
            TimelineEvent {
                timestamp: now_unix_ts(),
                workspace_id,
                from: actor_display.to_string(),
                to: "all".to_string(),
                from_label,
                to_label,
                kind: "design_synced".to_string(),
                summary: format!("@{actor_display} 已同步方案与需求基线至 v{current_version}（{chg}）"),
            },
        );
        if !intercepted_pairs.is_empty() {
            let tl_now = now_unix_ts();
            for (k, title) in &intercepted_pairs {
                Self::append_timeline_disk(
                    &self.arbiter_home,
                    &mut ws.timeline,
                    TimelineEvent {
                        timestamp: tl_now,
                        workspace_id,
                        from: "tasks.md".to_string(),
                        to: "board".to_string(),
                        from_label: Some("tasks.md".to_string()),
                        to_label: Some("看板审查区".to_string()),
                        kind: "md_checked_pending_review".to_string(),
                        summary: format!("#{k} {title} 检测到 tasks.md 已勾选，等待独立审查确认"),
                    },
                );
            }
        }
        let pending_reviews = if external_code_review && !intercepted_keys.is_empty() {
            self.enqueue_or_deliver_intercepted_reviews_locked(
                workspace_id,
                ws,
                &cfg,
                &skey,
                &intercepted_keys,
                &dispatch_ids,
                &biz_repos_for_handoff,
            )
        } else {
            Vec::new()
        };
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        for req in pending_reviews {
            self.push_pending_code_review(req);
        }
        drop(map);
        if !revert_pairs.is_empty() {
            let tasks_paths = self.resolve_workspace_tasks_paths(workspace_id, &cfg);
            for (k, title) in &revert_pairs {
                update_workspace_task_done_state(&tasks_paths, k, title, false);
            }
        }
        self.notify_ui();
        Ok(current_version)
    }

    /// 轻量递增方案修订号 `design_revision`（供磁盘轮询漂移检测与重写方案派发复用）：
    /// 不修改 `tasks_synced_design_rev`、`design_critic_verdict`、`design_sync_in_progress`、`bugs` 或 `timeline`
    pub fn flow_bump_design_revision(
        &self,
        workspace_id: Uuid,
        next_sha: Option<&str>,
    ) -> Result<u32> {
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        if cfg.mode == FlowMode::Scratch {
            bail!("临时任务模式无需递增方案修订号");
        }
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        overlay.design_revision += 1;
        if let Some(sha) = next_sha.map(str::trim).filter(|s| !s.is_empty()) {
            overlay.design_docs_sha256 = Some(sha.to_string());
        }
        overlay.design_critic_reviewed_version = None;
        overlay.design_critic_reviewed_design_rev = None;
        if let Some(snap) = overlay.validate_snapshot.as_mut()
            && snap.docs_sha256.is_none()
        {
            snap.fingerprint = if snap.fingerprint == 0 { 1 } else { 0 };
        }
        let next_rev = overlay.design_revision;
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(next_rev)
    }

    /// 按变更精确锁定递增 `design_revision`（`active_overlay_key` 失配时返回 `Ok(None)`）
    pub fn flow_bump_design_revision_for_change(
        &self,
        workspace_id: Uuid,
        expected_change_key: &str,
        next_sha: Option<&str>,
    ) -> Result<Option<u32>> {
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        if cfg.mode == FlowMode::Scratch || active_overlay_key(&cfg) != expected_change_key {
            return Ok(None);
        }
        let overlay = Self::ensure_overlay_locked(
            &self.arbiter_home,
            workspace_id,
            ws,
            expected_change_key,
        );
        overlay.design_revision += 1;
        if let Some(sha) = next_sha.map(str::trim).filter(|s| !s.is_empty()) {
            overlay.design_docs_sha256 = Some(sha.to_string());
        }
        overlay.design_critic_reviewed_version = None;
        overlay.design_critic_reviewed_design_rev = None;
        if let Some(snap) = overlay.validate_snapshot.as_mut()
            && snap.docs_sha256.is_none()
        {
            snap.fingerprint = if snap.fingerprint == 0 { 1 } else { 0 };
        }
        let next_rev = overlay.design_revision;
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, expected_change_key, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(Some(next_rev))
    }

    /// 追加阶段流转事件至 stage_history 并持久化落盘
    pub fn flow_record_stage_event(
        &self,
        workspace_id: Uuid,
        mut event: StageFlowEvent,
    ) -> Result<()> {
        if event.timestamp <= 0 {
            event.timestamp = now_unix_ts();
        }
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        overlay.stage_history.push(event);
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(())
    }

    /// 撤销方案「已同步」状态并重新标脏退回基线对齐，同时记录 Rollback 事件至 stage_history
    pub fn flow_mark_design_dirty_rollback(
        &self,
        workspace_id: Uuid,
        actor: &str,
        note: Option<&str>,
    ) -> Result<()> {
        let _ = self.upgrade_legacy_design_baseline_if_unmodified(workspace_id);
        let actor_clean = actor.trim().trim_start_matches('@');
        let actor_display = if actor_clean.is_empty() {
            "user"
        } else {
            actor_clean
        };
        let note_text = note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| "撤销已同步状态并重新标脏，退回对齐需求基线".to_string());

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let from_step = if overlay.design_critic_reviewed_version.is_some() {
            4
        } else if overlay.design_synced_version > 0 && !overlay.proposal_content_drifted {
            3
        } else if overlay.design_sync_in_progress {
            2
        } else {
            1
        };
        overlay.proposal_content_drifted = true;
        overlay.design_synced_version = 0;
        overlay.design_sync_in_progress = false;
        overlay.stage_history.push(StageFlowEvent {
            timestamp: now_unix_ts(),
            stage: "design".to_string(),
            from_step,
            to_step: 1,
            kind: StageFlowKind::Rollback,
            actor: actor_display.to_string(),
            note: note_text,
            archive_source: None,
        });
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(())
    }

    /// 设置或清除方案挑刺审查版本，并记录对应阶段流转事件至 stage_history
    pub fn flow_set_design_critic_reviewed(
        &self,
        workspace_id: Uuid,
        reviewed_version: Option<u32>,
        actor: &str,
        note: Option<&str>,
    ) -> Result<()> {
        let actor_clean = actor.trim().trim_start_matches('@');
        let actor_display = if actor_clean.is_empty() {
            "user"
        } else {
            actor_clean
        };
        let (from_step, to_step, kind, default_note) = match reviewed_version {
            Some(v) => (
                3,
                4,
                StageFlowKind::Advance,
                format!("已完成方案挑刺审查（v{v}）"),
            ),
            None => (
                4,
                3,
                StageFlowKind::Rollback,
                "清除挑刺审查标记，退回重新挑刺审查".to_string(),
            ),
        };
        let note_text = note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(default_note);

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let design_rev = overlay.design_revision;
        overlay.design_critic_reviewed_version = reviewed_version;
        overlay.design_critic_reviewed_design_rev = reviewed_version.map(|_| design_rev);
        overlay.design_critic_verdict = reviewed_version.map(|v| CriticVerdict {
            version: v,
            design_revision: design_rev,
            outcome: CriticOutcome::Pass,
            summary: note_text.clone(),
            reporter: actor_display.to_string(),
            at: now_unix_ts(),
            suppress_auto_replan: false,
        });
        overlay.stage_history.push(StageFlowEvent {
            timestamp: now_unix_ts(),
            stage: "design".to_string(),
            from_step,
            to_step,
            kind,
            actor: actor_display.to_string(),
            note: note_text,
            archive_source: None,
        });
        if let Some(ref mut disp) = overlay.active_critic_dispatch
            && disp.state != CriticDispatchState::Consumed
        {
            disp.state = CriticDispatchState::Consumed;
        }
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(())
    }

    /// 根据当前 proposal_baseline.snapshot_rel_path 读取快照恢复写入磁盘 proposal.md，对齐基线/漂移标记并记录 Rollback 事件
    pub fn flow_restore_proposal_baseline_snapshot(
        &self,
        workspace_id: Uuid,
        actor: &str,
        note: Option<&str>,
    ) -> Result<u32> {
        let cfg_pre = self.workspace_flow_config(workspace_id);
        let (chg, _, proposal_path) =
            self.resolve_active_proposal_path(workspace_id, &cfg_pre, true)?;
        let actor_clean = actor.trim().trim_start_matches('@');
        let actor_display = if actor_clean.is_empty() {
            "user"
        } else {
            actor_clean
        };

        let (snap_path, restored_ver) = {
            let mut map = self
                .workspaces
                .lock()
                .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
            let ws = map.entry(workspace_id).or_default();
            let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
            let skey = active_overlay_key(&cfg);
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let baseline = overlay
                .proposal_baseline
                .as_ref()
                .context("当前变更尚未记录 Proposal 基线快照")?;
            let ws_dir = self
                .arbiter_home
                .join("workspaces")
                .join(workspace_id.to_string());
            let path = Self::resolve_safe_baseline_snapshot_path(
                &ws_dir,
                &skey,
                &baseline.snapshot_rel_path,
            )?;
            (path, baseline.version.max(1))
        };

        let snapshot_content = fs::read_to_string(&snap_path).with_context(|| {
            format!("读取 Proposal 基线快照失败: {}", snap_path.display())
        })?;
        if let Some(parent) = proposal_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&proposal_path, &snapshot_content).with_context(|| {
            format!("恢复写入 proposal.md 失败: {}", proposal_path.display())
        })?;

        let restored_sha = compute_sha256_hex(&snapshot_content);
        let note_text = note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("已恢复 proposal.md 至基线快照 v{restored_ver}（{chg}）"));

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        overlay.proposal_version = restored_ver;
        if overlay.design_synced_version > restored_ver {
            overlay.design_synced_version = restored_ver;
        }
        overlay.proposal_content_drifted = false;
        overlay.design_sync_in_progress = false;
        overlay.last_drift_alert_sha256 = None;
        if let Some(ref mut bl) = overlay.proposal_baseline {
            bl.content_sha256 = restored_sha;
            bl.version = restored_ver;
        }
        if !is_proposal_design_drifted(overlay) {
            for t in &mut overlay.tasks {
                t.stale = false;
            }
        }
        overlay.stage_history.push(StageFlowEvent {
            timestamp: now_unix_ts(),
            stage: "requirement".to_string(),
            from_step: 2,
            to_step: 3,
            kind: StageFlowKind::Rollback,
            actor: actor_display.to_string(),
            note: note_text.clone(),
            archive_source: None,
        });
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        let from_label = format_actor_label(&ws.terminals, actor_display);
        let to_label = format_actor_label(&ws.terminals, "all");
        Self::append_timeline_disk(
            &self.arbiter_home,
            &mut ws.timeline,
            TimelineEvent {
                timestamp: now_unix_ts(),
                workspace_id,
                from: actor_display.to_string(),
                to: "all".to_string(),
                from_label,
                to_label,
                kind: "proposal_restored".to_string(),
                summary: format!("@{actor_display} {note_text}"),
            },
        );
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(restored_ver)
    }

    /// 重开已完成/待审查任务回待办（同步取消勾选 tasks.md）
    pub fn flow_reopen_task(
        &self,
        workspace_id: Uuid,
        key: &str,
        actor: &str,
        reason: Option<String>,
    ) -> Result<FlowTask> {
        let _ = self.upgrade_legacy_design_baseline_if_unmodified(workspace_id);
        let actor_clean = actor.trim().trim_start_matches('@').to_string();
        let cfg = self.workspace_flow_config(workspace_id);
        let tasks_paths = self.resolve_workspace_tasks_paths(workspace_id, &cfg);

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map
            .get_mut(&workspace_id)
            .with_context(|| format!("未找到工作区 {workspace_id}"))?;
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let alive_agents: HashSet<String> = ws
            .terminals
            .iter()
            .filter(|t| t.is_alive() && t.provider_id != "shell")
            .map(|t| t.agent_name.clone())
            .collect();
        let task_title = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let task = overlay
                .tasks
                .iter_mut()
                .find(|t| t.key == key)
                .with_context(|| format!("未找到任务 #{key}"))?;
            let now = now_unix_ts();
            let note_str = reason
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "需求变更/返工重开".to_string());
            if task.assignee.as_deref().is_some_and(|a| {
                !is_human_actor(a) && !alive_agents.contains(a.trim().trim_start_matches('@'))
            }) {
                task.assignee = None;
            }
            task.status = SwarmTaskStatus::Todo;
            task.stale = false;
            task.revision = cfg.revision.max(1);
            task.note = note_str.clone();
            task.stop_hook_hint = false;
            task.escalated = false;
            task.review_rounds = 0;
            task.updated_at = now;
            task.history.push(FlowTaskEvent {
                timestamp: now,
                actor: actor_clean,
                kind: "reopened".to_string(),
                note: note_str,
            });
            let task_title = task.title.clone();
            mark_passed_command_checks_stale(overlay);
            task_title
        };

        update_workspace_task_done_state(&tasks_paths, key, &task_title, false);

        Self::cancel_pending_code_reviews_locked(
            &self.arbiter_home,
            &self.pending_code_reviews,
            workspace_id,
            ws,
            CancelScope::TaskInvalidated {
                change_key: skey.clone(),
                task_key: key.to_string(),
            },
            "任务已重开，取消待投递审查",
        );
        let cloned = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let task = overlay
                .tasks
                .iter_mut()
                .find(|t| t.key == key)
                .with_context(|| format!("未找到任务 #{key}"))?;
            task.clear_review_dispatch();
            let cloned = task.clone();
            let snap = overlay.clone();
            Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
            cloned
        };
        let tripped_by_task = ws.same_task_auto_hops.remove(&(skey, key.to_string()))
            .is_some_and(|hops| hops >= MAX_SAME_TASK_REJECT_HOPS);
        if tripped_by_task && ws.circuit_broken {
            ws.circuit_broken = false;
            ws.auto_hop_count = 0;
            Self::save_inboxes_disk_locked(&self.arbiter_home, workspace_id, ws);
        }
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(cloned)
    }

    /// 记录需求级共享决策并同步广播给工作区在线终端
    pub fn flow_add_decision(
        &self,
        workspace_id: Uuid,
        content: String,
        actor: &str,
    ) -> Result<usize> {
        let clean = content.trim().to_string();
        if clean.is_empty() {
            bail!("决策内容不能为空");
        }
        let actor_clean = actor.trim().trim_start_matches('@').to_string();
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let mut cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let now = now_unix_ts();
        cfg.decisions.push(DecisionEntry {
            timestamp: now,
            actor: actor_clean.clone(),
            content: clean.clone(),
        });
        let total = cfg.decisions.len();
        ws.flow_config = Some(cfg.clone());
        self.save_flow_config_disk(workspace_id, &cfg);
        write_decisions_disk(&self.arbiter_home, workspace_id, &cfg.decisions);

        // 收口无差别全员广播：仅持久化 decisions.md 并刷新协同时间线事件
        let from_label = format_actor_label(&ws.terminals, &actor_clean);
        Self::append_timeline_disk(
            &self.arbiter_home,
            &mut ws.timeline,
            TimelineEvent {
                timestamp: now_unix_ts(),
                workspace_id,
                from: actor_clean,
                to: "decisions.md".to_string(),
                from_label,
                to_label: Some("共享决策".to_string()),
                kind: "decision".to_string(),
                summary: summarize(&clean),
            },
        );
        drop(map);
        self.notify_ui();
        Ok(total)
    }

    /// 任务热替换接力：生成含当前 diff/Findings/Decisions 的交接包并无缝切换执行终端
    pub fn flow_hot_swap_task(
        &self,
        workspace_id: Uuid,
        key: &str,
        target_agent: &str,
        actor: &str,
        note: Option<String>,
    ) -> Result<FlowTask> {
        let clean_target = target_agent.trim().trim_start_matches('@').to_string();
        if clean_target.is_empty() {
            bail!("目标终端不能为空");
        }
        let actor_clean = actor.trim().trim_start_matches('@').to_string();
        let biz_repos = self.prelock_business_repos(workspace_id);
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map
            .get_mut(&workspace_id)
            .with_context(|| format!("工作区 {workspace_id} 尚无活跃终端"))?;
        if !ws
            .terminals
            .iter()
            .any(|t| t.agent_name == clean_target && t.is_alive())
        {
            bail!("目标终端 @{clean_target} 不在线");
        }
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let git_dirs = merge_handoff_git_dirs(&biz_repos, ws);

        let msg = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let task = overlay
                .tasks
                .iter_mut()
                .find(|t| t.key == key)
                .with_context(|| format!("未找到任务 #{key}"))?;
            let prev = task.assignee.clone().unwrap_or_else(|| "未指派".to_string());
            let note_str = note
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("从 @{prev} 热转接给 @{clean_target}"));
            let now = now_unix_ts();
            task.assignee = Some(clean_target.clone());
            task.status = SwarmTaskStatus::Doing;
            task.stop_hook_hint = false;
            task.updated_at = now;
            task.history.push(FlowTaskEvent {
                timestamp: now,
                actor: actor_clean.clone(),
                kind: "handoff".to_string(),
                note: note_str.clone(),
            });
            let handoff_path = write_handoff_packet(
                &self.arbiter_home,
                workspace_id,
                &format!("hotswap-{}", sanitize_key(key)),
                &format!("热接力交接 · #{} {}", task.key, task.title),
                &cfg,
                task,
                &git_dirs,
                &format!("前任执行者: @{prev}\n接力说明: {note_str}"),
            );
            let handoff_hint = handoff_path
                .as_ref()
                .map(|p| format!("\n交接包路径: `{}`", p.display()))
                .unwrap_or_default();
            let msg = format!(
                "[任务热接力 · #{key}] {}\n原执行者 @{prev}，现交由你继续完成。{handoff_hint}\n请先阅读交接包与工作区现有改动后继续实现，完成后执行 `arbiter-ctl spec submit {key} \"摘要\"`。",
                task.title
            );
            let snap = overlay.clone();
            Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
            msg
        };

        let is_human = is_human_actor(&actor_clean);
        if is_human {
            Self::reset_auto_hop_locked(&self.arbiter_home, workspace_id, ws);
        }
        Self::cancel_pending_code_reviews_locked(
            &self.arbiter_home,
            &self.pending_code_reviews,
            workspace_id,
            ws,
            CancelScope::TaskInvalidated {
                change_key: skey.clone(),
                task_key: key.to_string(),
            },
            "任务已热转接，取消旧待投递审查",
        );
        let cloned = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let task = overlay
                .tasks
                .iter_mut()
                .find(|t| t.key == key)
                .with_context(|| format!("未找到任务 #{key}"))?;
            task.clear_review_dispatch();
            let cloned = task.clone();
            let snap = overlay.clone();
            Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
            cloned
        };
        Self::deliver_or_enqueue_locked(&self.arbiter_home,
            workspace_id,
            ws,
            &clean_target,
            &actor_clean,
            msg,
            "hot_swap",
            !is_human,
        )?;
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(cloned)
    }

    /// 派发方案挑刺（Design Critic）：由独立审查终端在编码前审阅提案与设计漏洞
    pub fn flow_dispatch_design_critic(
        &self,
        workspace_id: Uuid,
        actor: &str,
        explicit_critic: Option<&str>,
    ) -> Result<String> {
        self.flow_dispatch_design_critic_with_pre_compact(
            workspace_id,
            actor,
            explicit_critic,
            None,
        )
    }

    /// 派发方案挑刺（Design Critic），支持复用空闲终端前按阶段槽位触发预紧缩
    pub fn flow_dispatch_design_critic_with_pre_compact(
        &self,
        workspace_id: Uuid,
        actor: &str,
        explicit_critic: Option<&str>,
        pre_compact_slot: Option<StageSlot>,
    ) -> Result<String> {
        self.flow_dispatch_design_critic_for_change_with_pre_compact(
            workspace_id,
            actor,
            explicit_critic,
            None,
            None,
            None,
            false,
            pre_compact_slot,
        )
    }

    /// 按变更与修订精确锁定派发方案挑刺：持久化递增终端历史派发计数并写入 `PendingCommit` 派发令牌
    #[allow(clippy::too_many_arguments)]
    pub fn flow_dispatch_design_critic_for_change(
        &self,
        workspace_id: Uuid,
        actor: &str,
        explicit_critic: Option<&str>,
        expected_spec_root: Option<&Path>,
        expected_change_key: Option<&str>,
        expected_key: Option<(u32, u32)>,
        require_clean_sync: bool,
    ) -> Result<String> {
        self.flow_dispatch_design_critic_for_change_with_pre_compact(
            workspace_id,
            actor,
            explicit_critic,
            expected_spec_root,
            expected_change_key,
            expected_key,
            require_clean_sync,
            None,
        )
    }

    /// 按变更与修订精确锁定派发方案挑刺（支持复用空闲终端前按阶段槽位触发预紧缩）
    #[allow(clippy::too_many_arguments)]
    pub fn flow_dispatch_design_critic_for_change_with_pre_compact(
        &self,
        workspace_id: Uuid,
        actor: &str,
        explicit_critic: Option<&str>,
        expected_spec_root: Option<&Path>,
        expected_change_key: Option<&str>,
        expected_key: Option<(u32, u32)>,
        require_clean_sync: bool,
        pre_compact_slot: Option<StageSlot>,
    ) -> Result<String> {
        let actor_clean = actor.trim().trim_start_matches('@').to_string();
        let cfg_pre = self.workspace_flow_config(workspace_id);
        let (biz_repos, chg_id_opt) = self.workspace_business_repos(workspace_id, &cfg_pre);
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map
            .get_mut(&workspace_id)
            .with_context(|| format!("工作区 {workspace_id} 尚无活跃终端"))?;
        let mut cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        if let Some(exp_root) = expected_spec_root
            && !cfg
                .spec_root
                .as_deref()
                .is_some_and(|r| paths_equal(r, exp_root))
        {
            bail!("工作区规范根目录已改绑，中止方案挑刺派发");
        }
        let skey = active_overlay_key(&cfg);
        if let Some(exp_chg) = expected_change_key
            && skey != exp_chg
        {
            bail!("工作区活跃变更已切换（当前 `{skey}` != 预期 `{exp_chg}`），中止方案挑刺派发");
        }
        let is_human = is_human_actor(&actor_clean);
        let exclude = (!is_human).then_some(actor_clean.as_str());
        let critic = if let Some(explicit) = explicit_critic
            .map(|s| s.trim().trim_start_matches('@'))
            .filter(|s| !s.is_empty())
        {
            if !ws
                .terminals
                .iter()
                .any(|t| t.is_alive() && t.agent_name == explicit)
            {
                bail!("目标终端 @{explicit} 未运行");
            }
            explicit.to_string()
        } else {
            Self::resolve_stage_agent_locked(
                &self.arbiter_home,
                ws,
                &cfg,
                StageSlot::Critic,
                exclude,
            )
            .context("当前工作区暂无可用于方案挑刺的在线终端")?
        };
        let (change_slug, change_dir_hint) =
            match (cfg.spec_root.as_ref(), cfg.active_change.as_deref()) {
                (Some(r), Some(c)) => (
                    c.to_string(),
                    r.join("openspec").join("changes").join(c).display().to_string(),
                ),
                _ => bail!("当前工作区尚未绑定 OpenSpec 变更"),
            };
        let (effective_biz_count, pv, dr) = {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            if require_clean_sync
                && (overlay.proposal_content_drifted || overlay.design_sync_in_progress)
            {
                bail!("需求基线或方案同步尚未闭合，暂不派发方案挑刺");
            }
            let pv = crate::flow::critic_version(overlay);
            let dr = overlay.design_revision;
            if let Some(exp_key) = expected_key
                && (pv, dr) != exp_key
            {
                bail!("方案版本已变更（当前 ({pv}, {dr}) != 预期 {:?}），中止派发", exp_key);
            }
            let redundant_repos: HashSet<&str> = overlay
                .repo_scope_suggestions
                .iter()
                .filter(|s| {
                    s.kind == RepoScopeSuggestionKind::Redundant
                        && matches!(
                            s.status,
                            RepoScopeSuggestionStatus::Pending | RepoScopeSuggestionStatus::Applied
                        )
                })
                .map(|s| s.repo_name.as_str())
                .collect();
            let count = biz_repos
                .iter()
                .filter(|(rname, _)| !redundant_repos.contains(rname.as_str()))
                .count();
            (count, pv, dr)
        };
        let is_multi_effective = effective_biz_count >= 2;
        let sub_hints: Vec<String> = biz_repos
            .iter()
            .map(|(rname, rpath)| {
                let sub_dir =
                    resolve_subrepo_change_dir(rpath, &change_slug, chg_id_opt.as_deref());
                format!("  - `{rname}`: `{}`", sub_dir.display())
            })
            .collect();
        let scope_block = if sub_hints.is_empty() {
            format!("规范目录: `{change_dir_hint}`")
        } else if is_multi_effective {
            format!(
                "需求总仓目录 (仅看 proposal.md): `{change_dir_hint}`\n\
                 各业务子仓变更目录 (看主仓 overall-design.md，以及各子仓 design.md / tasks.md / test-plan.md / specs/):\n{}",
                sub_hints.join("\n")
            )
        } else {
            format!(
                "需求总仓目录 (仅看 proposal.md): `{change_dir_hint}`\n\
                 业务子仓变更目录 (看 design.md / tasks.md / test-plan.md / specs/):\n{}",
                sub_hints.join("\n")
            )
        };

        let prev_count = cfg
            .critic_dispatch_counts_by_agent
            .get(&critic)
            .copied()
            .unwrap_or(0);
        let require_explicit_dispatch_id = prev_count >= 1;
        cfg.critic_dispatch_counts_by_agent
            .insert(critic.clone(), prev_count.saturating_add(1));
        let dispatch_id = cfg.next_critic_dispatch_id.max(1);
        cfg.next_critic_dispatch_id = dispatch_id.saturating_add(1);
        let bind_gen = cfg.flow_bind_gen.max(ws.flow_bind_gen);
        ws.flow_config = Some(cfg.clone());
        self.save_flow_config_disk(workspace_id, &cfg);

        let persisted = PersistedCriticDispatch {
            dispatch_id,
            change_key: skey.clone(),
            proposal_version: pv,
            design_revision: dr,
            bind_gen,
            agent_name: critic.clone(),
            state: CriticDispatchState::PendingCommit,
            require_explicit_dispatch_id,
        };
        {
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            overlay.active_critic_dispatch = Some(persisted);
            let snap = overlay.clone();
            Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        }

        let explicit_token_clause = format!(
            "\n\n请务必附带本轮派发令牌上报结论（否则将被系统拒收）：\n\
             - `arbiter-ctl spec critic pass \"<结论摘要>\" --dispatch-id {dispatch_id} --change {skey} --proposal-version {pv} --design-revision {dr}`\n\
             - `arbiter-ctl spec critic block \"<阻塞项摘要>\" --dispatch-id {dispatch_id} --change {skey} --proposal-version {pv} --design-revision {dr}`"
        );
        let base_msg = if is_multi_effective {
            format!(
                "[方案挑刺 (Design Critic)]\n{scope_block}\n请在写代码前对照真实代码审阅 proposal.md / 主仓 overall-design.md / 各子仓 design.md、specs/、tasks.md 与 test-plan.md：\n1. 重点排查跨仓契约漏洞、存量兼容风险、公共包约束与边界遗漏（如子仓 design.md/tasks.md/overall-design.md 误放到总仓也一并指出迁移）；\n2. 仅通过 `arbiter-ctl spec critic pass|block` 上报结论与阻塞项摘要（勿私聊其他终端或写入共享决策，系统将按配置自动决定是否回流修订）。{}",
                arbiter_plugin::openspec_critic_report_clause()
            )
        } else if sub_hints.is_empty() {
            format!(
                "[方案挑刺 (Design Critic)]\n{scope_block}\n请在写代码前对照真实代码审阅 proposal.md / design.md、specs/、tasks.md 与 test-plan.md：\n1. 重点排查契约漏洞、存量兼容风险、公共包约束与边界遗漏；\n2. 仅通过 `arbiter-ctl spec critic pass|block` 上报结论与阻塞项摘要（勿私聊其他终端或写入共享决策，系统将按配置自动决定是否回流修订）。{}",
                arbiter_plugin::openspec_critic_report_clause()
            )
        } else {
            format!(
                "[方案挑刺 (Design Critic)]\n{scope_block}\n请在写代码前对照真实代码审阅 proposal.md / design.md、specs/、tasks.md 与 test-plan.md：\n1. 重点排查契约漏洞、存量兼容风险、公共包约束与边界遗漏（如子仓 design.md/tasks.md 误放到总仓也一并指出迁移）；\n2. 仅通过 `arbiter-ctl spec critic pass|block` 上报结论与阻塞项摘要（勿私聊其他终端或写入共享决策，系统将按配置自动决定是否回流修订）。{}",
                arbiter_plugin::openspec_critic_report_clause()
            )
        };
        let msg = format!("{base_msg}\n\n{OPENSPEC_DESIGN_CRITIC_SCOPE_GUARD}{explicit_token_clause}");

        if is_human {
            Self::reset_auto_hop_locked(&self.arbiter_home, workspace_id, ws);
        }
        let is_auto_hop = !(is_human || actor_clean == "auto");
        let meta = PendingDeliveryMeta::DesignCritic(ActiveCriticDispatch {
            workspace_id,
            dispatch_id,
            change_key: skey.clone(),
            proposal_version: pv,
            design_revision: dr,
            bind_gen,
            agent_name: critic.clone(),
        });
        self.deliver_or_enqueue_with_meta_locked(
            workspace_id,
            ws,
            &critic,
            &actor_clean,
            msg,
            "design_critic",
            is_auto_hop,
            Some(meta),
            pre_compact_slot,
        )?;
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        overlay.design_critic_dispatched_version = Some(pv);
        overlay.design_critic_dispatched_design_rev = Some(dr);
        overlay.design_critic_dispatched_agent = Some(critic.clone());
        overlay.pending_auto_critic_key = None;
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(critic)
    }

    /// 读取全局默认「自动挑刺阻塞回流上限」
    pub fn global_auto_critic_replan_max_rounds(&self) -> u32 {
        global_auto_critic_replan_max_rounds(&self.arbiter_home)
    }

    /// 持久化全局默认「自动挑刺阻塞回流上限」（钳位至 `1..=10`）
    pub fn save_global_auto_critic_replan_max_rounds(&self, max_rounds: u32) -> Result<()> {
        let prev_global = global_auto_critic_replan_max_rounds(&self.arbiter_home);
        save_global_auto_critic_replan_max_rounds(&self.arbiter_home, max_rounds)?;
        let new_global = clamp_auto_critic_replan_max_rounds(max_rounds);
        if new_global > prev_global
            && let Ok(mut map) = self.workspaces.lock()
        {
            let mut cleared_ws = Vec::new();
            for (ws_id, ws) in map.iter_mut() {
                let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, *ws_id, ws);
                if cfg.auto_critic_replan_max_rounds.is_none() && cfg.mode != FlowMode::Scratch {
                    let skey = active_overlay_key(&cfg);
                    let overlay =
                        Self::ensure_overlay_locked(&self.arbiter_home, *ws_id, ws, &skey);
                    if overlay.auto_critic_replan_rounds < new_global {
                        cleared_ws.push(*ws_id);
                        self.mark_workspace_spec_dirty_locked(*ws_id, ws);
                    }
                }
            }
            if !cleared_ws.is_empty()
                && let Ok(mut pending) = self.pending_replan_backoff_clears.lock()
            {
                pending.extend(cleared_ws);
            }
        }
        self.notify_ui();
        Ok(())
    }

    /// 计算工作区当前生效的「自动挑刺阻塞回流上限」
    pub fn effective_auto_critic_replan_max_rounds(&self, workspace_id: Uuid) -> u32 {
        let cfg = self.workspace_flow_config(workspace_id);
        let global_default = global_auto_critic_replan_max_rounds(&self.arbiter_home);
        effective_auto_critic_replan_max_rounds(&cfg, global_default)
    }

    /// 持久化设置工作区覆盖的「自动挑刺阻塞回流上限」（`None` 表示跟随全局默认）
    pub fn flow_set_auto_critic_replan_max_rounds(
        &self,
        workspace_id: Uuid,
        max_rounds: Option<u32>,
    ) -> Result<()> {
        let global_default = global_auto_critic_replan_max_rounds(&self.arbiter_home);
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let mut cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let prev_effective = effective_auto_critic_replan_max_rounds(&cfg, global_default);
        cfg.auto_critic_replan_max_rounds = max_rounds.map(clamp_auto_critic_replan_max_rounds);
        let new_effective = effective_auto_critic_replan_max_rounds(&cfg, global_default);
        ws.flow_config = Some(cfg.clone());
        self.save_flow_config_disk(workspace_id, &cfg);
        if new_effective > prev_effective && cfg.mode != FlowMode::Scratch {
            let skey = active_overlay_key(&cfg);
            let overlay =
                Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            if overlay.auto_critic_replan_rounds < new_effective
                && let Ok(mut pending) = self.pending_replan_backoff_clears.lock()
            {
                pending.insert(workspace_id);
            }
        }
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(())
    }

    /// 持久化设置「挑刺阻塞自动回流修订」开关
    pub fn flow_set_auto_critic_replan(&self, workspace_id: Uuid, enabled: bool) -> Result<()> {
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let mut cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        cfg.auto_critic_replan = enabled;
        ws.flow_config = Some(cfg.clone());
        self.save_flow_config_disk(workspace_id, &cfg);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(())
    }

    /// 持久化设置「外部代码交叉互审」开关
    pub fn flow_set_external_code_review(&self, workspace_id: Uuid, enabled: bool) -> Result<()> {
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let mut cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        cfg.external_code_review = enabled;
        ws.flow_config = Some(cfg.clone());
        self.save_flow_config_disk(workspace_id, &cfg);
        if !enabled {
            let skey = active_overlay_key(&cfg);
            {
                let terminals = &ws.terminals;
                let overlay = ws
                    .flow_overlays
                    .entry(skey.clone())
                    .or_insert_with(|| Self::load_overlay_disk(&self.arbiter_home, workspace_id, &skey));
                if Self::sanitize_overlay_reviewers_locked(terminals, false, true, &skey, overlay) {
                    let snap = overlay.clone();
                    Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
                }
            }
            Self::cancel_pending_code_reviews_locked(
                &self.arbiter_home,
                &self.pending_code_reviews,
                workspace_id,
                ws,
                CancelScope::ExternalCodeReviewDisabled,
                "外部代码交叉互审已关闭，取消待投递审查",
            );
        }
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(())
    }

    pub fn flow_mark_auto_critic_dispatched(&self, workspace_id: Uuid, key: (u32, u32)) {
        if let Ok(mut map) = self.workspaces.lock() {
            let ws = map.entry(workspace_id).or_default();
            let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
            let skey = active_overlay_key(&cfg);
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            overlay.auto_critic_last_key = Some(key);
            overlay.pending_auto_critic_key = None;
            let snap = overlay.clone();
            Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
            self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        }
    }

    /// 按变更与版本精确锁定记录自动挑刺已派发（`active_overlay_key` 或 `(pv, dr)` 失配时静默跳过）
    pub fn flow_mark_auto_critic_dispatched_for_change(
        &self,
        workspace_id: Uuid,
        expected_change_key: &str,
        key: (u32, u32),
    ) -> bool {
        if let Ok(mut map) = self.workspaces.lock() {
            let ws = map.entry(workspace_id).or_default();
            let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
            if active_overlay_key(&cfg) != expected_change_key {
                return false;
            }
            let overlay = Self::ensure_overlay_locked(
                &self.arbiter_home,
                workspace_id,
                ws,
                expected_change_key,
            );
            let cur_key = (crate::flow::critic_version(overlay), overlay.design_revision);
            if cur_key != key {
                return false;
            }
            overlay.auto_critic_last_key = Some(key);
            overlay.pending_auto_critic_key = None;
            let snap = overlay.clone();
            Self::save_overlay_disk(&self.arbiter_home, workspace_id, expected_change_key, &snap);
            self.mark_workspace_spec_dirty_locked(workspace_id, ws);
            return true;
        }
        false
    }

    pub fn flow_mark_auto_replan_dispatched(
        &self,
        workspace_id: Uuid,
        key: (u32, u32),
        next_rounds: u32,
    ) {
        if let Ok(mut map) = self.workspaces.lock() {
            let ws = map.entry(workspace_id).or_default();
            let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
            let skey = active_overlay_key(&cfg);
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            overlay.auto_replan_last_key = Some(key);
            overlay.auto_critic_replan_rounds = next_rounds;
            let snap = overlay.clone();
            Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
            self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        }
    }

    /// 按变更与版本精确锁定记录自动回流修订已派发（失配时静默跳过）
    pub fn flow_mark_auto_replan_dispatched_for_change(
        &self,
        workspace_id: Uuid,
        expected_change_key: &str,
        key: (u32, u32),
        next_rounds: u32,
    ) -> bool {
        if let Ok(mut map) = self.workspaces.lock() {
            let ws = map.entry(workspace_id).or_default();
            let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
            if active_overlay_key(&cfg) != expected_change_key {
                return false;
            }
            let overlay = Self::ensure_overlay_locked(
                &self.arbiter_home,
                workspace_id,
                ws,
                expected_change_key,
            );
            let cur_key = (crate::flow::critic_version(overlay), overlay.design_revision);
            if cur_key != key {
                return false;
            }
            overlay.auto_replan_last_key = Some(key);
            overlay.auto_critic_replan_rounds = next_rounds;
            let snap = overlay.clone();
            Self::save_overlay_disk(&self.arbiter_home, workspace_id, expected_change_key, &snap);
            self.mark_workspace_spec_dirty_locked(workspace_id, ws);
            return true;
        }
        false
    }

    pub fn flow_reset_auto_replan_rounds(&self, workspace_id: Uuid) {
        if let Ok(mut map) = self.workspaces.lock() {
            let ws = map.entry(workspace_id).or_default();
            let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
            let skey = active_overlay_key(&cfg);
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            if overlay.auto_critic_replan_rounds != 0 {
                overlay.auto_critic_replan_rounds = 0;
                let snap = overlay.clone();
                Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
                self.mark_workspace_spec_dirty_locked(workspace_id, ws);
            }
        }
        self.notify_ui();
    }

    /// 按变更隔离写入预检忽略仓列表（`expected_change_key` 为 `Some` 时校验当前活跃变更一致）
    pub fn flow_add_precheck_ignored_repos(
        &self,
        workspace_id: Uuid,
        expected_change_key: Option<&str>,
        repos: &[String],
    ) -> Result<bool> {
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        if cfg.mode == FlowMode::Scratch {
            return Ok(false);
        }
        let skey = active_overlay_key(&cfg);
        if let Some(exp) = expected_change_key
            && skey != exp
        {
            return Ok(false);
        }
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let mut changed = false;
        for repo in repos {
            let clean = repo.trim();
            if !clean.is_empty()
                && !overlay.precheck_ignored_repos.iter().any(|r| r == clean)
            {
                overlay.precheck_ignored_repos.push(clean.to_string());
                changed = true;
            }
        }
        if changed {
            let snap = overlay.clone();
            Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
            self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        }
        drop(map);
        if changed {
            self.notify_ui();
        }
        Ok(true)
    }

    /// 一次性将存量 `WorktreeSpec.ref_repos` 平滑迁移至原绑定变更的 `precheck_ignored_repos`
    pub fn flow_migrate_precheck_ignored_repos(
        &self,
        workspace_id: Uuid,
        expected_change_key: &str,
        legacy_ref_repos: &[String],
    ) -> Result<bool> {
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        if cfg.mode == FlowMode::Scratch || active_overlay_key(&cfg) != expected_change_key {
            return Ok(false);
        }
        let overlay = Self::ensure_overlay_locked(
            &self.arbiter_home,
            workspace_id,
            ws,
            expected_change_key,
        );
        if overlay.precheck_ignored_migrated {
            return Ok(false);
        }
        for repo in legacy_ref_repos {
            let clean = repo.trim();
            if !clean.is_empty()
                && !overlay.precheck_ignored_repos.iter().any(|r| r == clean)
            {
                overlay.precheck_ignored_repos.push(clean.to_string());
            }
        }
        overlay.precheck_ignored_migrated = true;
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, expected_change_key, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(true)
    }

    /// 在业务仓成功挂载后，从原发起变更及当前非 `Scratch` 活跃变更的 `precheck_ignored_repos` 移除已挂载仓名
    pub fn on_repos_mounted_cleanup_precheck_ignored(
        &self,
        workspace_id: Uuid,
        origin_change_key: Option<&str>,
        mounted_repos: &[String],
    ) {
        if mounted_repos.is_empty() {
            return;
        }
        let mounted_set: HashSet<&str> = mounted_repos
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if mounted_set.is_empty() {
            return;
        }
        let mut any_changed = false;
        if let Ok(mut map) = self.workspaces.lock() {
            let ws = map.entry(workspace_id).or_default();
            let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
            let mut keys_to_clean: Vec<String> = Vec::new();
            if let Some(orig) = origin_change_key.map(str::trim).filter(|s| !s.is_empty() && *s != "_scratch") {
                keys_to_clean.push(orig.to_string());
            }
            if cfg.mode != FlowMode::Scratch {
                let active_key = active_overlay_key(&cfg);
                if active_key != "_scratch" && !keys_to_clean.iter().any(|k| k == &active_key) {
                    keys_to_clean.push(active_key);
                }
            }
            for skey in keys_to_clean {
                let overlay =
                    Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
                let before = overlay.precheck_ignored_repos.len();
                overlay
                    .precheck_ignored_repos
                    .retain(|r| !mounted_set.contains(r.trim()));
                if overlay.precheck_ignored_repos.len() != before {
                    let snap = overlay.clone();
                    Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
                    any_changed = true;
                }
            }
            if any_changed {
                self.mark_workspace_spec_dirty_locked(workspace_id, ws);
            }
        }
        if any_changed {
            self.notify_ui();
        }
    }

    pub fn flow_checks(&self, workspace_id: Uuid) -> Vec<FlowCheckItem> {
        let Ok(mut map) = self.workspaces.lock() else {
            return Vec::new();
        };
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey)
            .checks
            .clone()
    }

    pub fn flow_add_check(
        &self,
        workspace_id: Uuid,
        name: String,
        kind: FlowCheckKind,
        repo_name: Option<String>,
        command: String,
        required: bool,
    ) -> Result<FlowCheckItem> {
        let clean_name = name.trim().to_string();
        if clean_name.is_empty() {
            bail!("检查项名称不能为空");
        }
        let clean_cmd = command.trim().to_string();
        if kind == FlowCheckKind::Command && clean_cmd.is_empty() {
            bail!("命令检查项必须填写执行命令");
        }
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let num = overlay.next_check_id.max(1);
        overlay.next_check_id = num + 1;
        let item = FlowCheckItem {
            id: format!("C-{num}"),
            name: clean_name,
            kind,
            repo_name: repo_name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            command: clean_cmd,
            required,
            status: FlowCheckStatus::Pending,
            exit_code: None,
            output_tail: String::new(),
            updated_at: now_unix_ts(),
        };
        overlay.checks.push(item.clone());
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(item)
    }

    pub fn flow_remove_check(&self, workspace_id: Uuid, id: &str) {
        if let Ok(mut map) = self.workspaces.lock()
            && let Some(ws) = map.get_mut(&workspace_id)
        {
            let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
            let skey = active_overlay_key(&cfg);
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            overlay.checks.retain(|c| c.id != id);
            let snap = overlay.clone();
            Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
            self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        }
        self.notify_ui();
    }

    pub fn flow_set_check_result(
        &self,
        workspace_id: Uuid,
        id: &str,
        status: FlowCheckStatus,
        exit_code: Option<i32>,
        output_tail: String,
    ) -> Result<FlowCheckItem> {
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let item = overlay
            .checks
            .iter_mut()
            .find(|c| c.id == id)
            .with_context(|| format!("未找到验证项: {id}"))?;
        item.status = status;
        item.exit_code = exit_code;
        item.output_tail = output_tail;
        item.updated_at = now_unix_ts();
        let cloned = item.clone();
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(cloned)
    }

    pub fn flow_dispatch_check_fix(
        &self,
        workspace_id: Uuid,
        id: &str,
        actor: &str,
    ) -> Result<String> {
        let actor_clean = actor.trim().trim_start_matches('@').to_string();
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map
            .get_mut(&workspace_id)
            .with_context(|| format!("工作区 {workspace_id} 尚无活跃终端"))?;
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let exclude = (!is_human_actor(&actor_clean)).then_some(actor_clean.as_str());
        let target = Self::resolve_stage_agent_locked(
            &self.arbiter_home,
            ws,
            &cfg,
            StageSlot::Implement,
            exclude,
        )
        .context("未找到可用的实现终端")?;
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let item = overlay
            .checks
            .iter()
            .find(|c| c.id == id)
            .with_context(|| format!("未找到验证项: {id}"))?
            .clone();
        let repo_hint = item
            .repo_name
            .as_deref()
            .map(|r| format!("\n目标仓库: `{r}`"))
            .unwrap_or_default();
        let msg = format!(
            "[验证检查失败修复 · {}]{repo_hint}\n执行命令: `{}`\n退出码: {}\n输出日志摘要:\n```\n{}\n```\n请定位修复后通知验证重跑。",
            item.name,
            item.command,
            item.exit_code.map(|c| c.to_string()).unwrap_or_else(|| "-".to_string()),
            item.output_tail
        );
        let is_human = is_human_actor(&actor_clean);
        if is_human {
            Self::reset_auto_hop_locked(&self.arbiter_home, workspace_id, ws);
        }
        Self::deliver_or_enqueue_locked(&self.arbiter_home,
            workspace_id,
            ws,
            &target,
            &actor_clean,
            msg,
            "check_fix",
            !is_human,
        )?;
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(target)
    }

    pub fn flow_promote_scratch_to_change(
        &self,
        workspace_id: Uuid,
        spec_root: &PathBuf,
        slug: &str,
        quick: bool,
    ) -> Result<String> {
        let created = create_openspec_change_ex(spec_root, slug, quick)?;
        let tasks_path = spec_root
            .join("openspec")
            .join("changes")
            .join(&created)
            .join("tasks.md");

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let (scratch_tasks, scratch_checks, scratch_next_check_id) = {
            let overlay =
                Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, "_scratch");
            let list: Vec<FlowTask> = overlay
                .tasks
                .drain(..)
                .filter(|t| !t.key.starts_with("STAGE-"))
                .collect();
            let checks = std::mem::take(&mut overlay.checks);
            let next_check_id = overlay.next_check_id.max(1);
            overlay.next_scratch_id = 1;
            overlay.next_check_id = 1;
            let empty_snap = overlay.clone();
            Self::save_overlay_disk(&self.arbiter_home, workspace_id, "_scratch", &empty_snap);
            (list, checks, next_check_id)
        };

        let new_skey = overlay_storage_key(Some(&created));
        // 任务已从旧 overlay 摘下；先按变更切换撤包，再清迁出任务上的轮次令牌。
        Self::cancel_pending_code_reviews_locked(
            &self.arbiter_home,
            &self.pending_code_reviews,
            workspace_id,
            ws,
            CancelScope::ChangeSwitched {
                new_change_key: new_skey.clone(),
            },
            "工作区已从临时模式切换至正式变更，取消旧待投递审查",
        );

        let mut migrated = Vec::with_capacity(scratch_tasks.len());
        for mut t in scratch_tasks {
            if t.review_dispatch_state != ReviewDispatchState::Idle
                || t.active_review_dispatch_id.is_some()
            {
                t.clear_review_dispatch();
            }
            let group = if t.group.trim().is_empty() {
                "1. 实施任务"
            } else {
                t.group.as_str()
            };
            if let Ok(item) = append_openspec_task(&tasks_path, group, &t.title) {
                if t.status == SwarmTaskStatus::Done {
                    let _ = set_openspec_task_done_by_key(
                        &tasks_path,
                        &item.task_key,
                        &item.text,
                        true,
                    );
                }
                t.key = item.task_key;
            }
            migrated.push(t);
        }

        let new_overlay = FlowRuntimeOverlay {
            next_scratch_id: 1,
            tasks: migrated,
            checks: scratch_checks,
            next_check_id: scratch_next_check_id,
            ..Default::default()
        };
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &new_skey, &new_overlay);
        ws.flow_overlays.insert(new_skey.clone(), new_overlay);

        let mut cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        cfg.mode = if quick {
            FlowMode::Quick
        } else {
            FlowMode::SpecDriven
        };
        cfg.spec_root = Some(spec_root.clone());
        cfg.active_change = Some(created.clone());
        cfg.flow_bind_gen = cfg.flow_bind_gen.saturating_add(1);
        ws.flow_bind_gen = cfg.flow_bind_gen;
        ws.flow_config = Some(cfg.clone());
        ws.last_spec_fingerprint = 0;
        self.save_flow_config_disk(workspace_id, &cfg);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);

        self.refresh_workspace_prompt_files(workspace_id);
        self.notify_ui();
        Ok(created)
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_discovery_sync(
        &self,
        workspace_id: Uuid,
        actor: &str,
        discovery_id: Option<String>,
        status: Option<String>,
        final_title: Option<String>,
        final_summary: Option<String>,
        suggested_slug: Option<String>,
        result_file: Option<String>,
        promoted_change: Option<String>,
    ) -> Result<serde_json::Value> {
        let hist_path = self
            .arbiter_home
            .join("workspaces")
            .join(workspace_id.to_string())
            .join("discoveries.json");
        if let Some(parent) = hist_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut records: Vec<serde_json::Value> = fs::read_to_string(&hist_path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();

        let now = now_unix_ts();
        let norm_actor = actor.trim().trim_start_matches('@');
        let result_path_opt = result_file
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);

        let match_idx = records
            .iter()
            .position(|rec| {
                discovery_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_some_and(|did| rec.get("id").and_then(|v| v.as_str()) == Some(did))
            })
            .or_else(|| {
                result_path_opt.as_ref().and_then(|rp| {
                    records.iter().position(|rec| {
                        rec.get("dir_path")
                            .and_then(|v| v.as_str())
                            .is_some_and(|dp| rp.starts_with(PathBuf::from(dp)))
                    })
                })
            })
            .or_else(|| {
                records.iter().position(|rec| {
                    rec.get("promoted_change").and_then(|v| v.as_str()).is_none()
                        && rec.get("agent_name").and_then(|v| v.as_str()) == Some(norm_actor)
                })
            })
            .or_else(|| {
                records
                    .iter()
                    .position(|rec| rec.get("promoted_change").and_then(|v| v.as_str()).is_none())
            });

        let resolved_idx = match match_idx {
            Some(idx) => idx,
            None => {
                let id = discovery_id
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| format!("disc-{now}"));
                let init_title = final_title
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "终端需求孵化".to_string());
                let init_body = final_summary.clone().unwrap_or_default();
                records.insert(
                    0,
                    serde_json::json!({
                        "id": id,
                        "created_at": now,
                        "title": init_title,
                        "body": init_body,
                        "attachments": [],
                        "agent_name": norm_actor,
                        "prompt_file": null,
                        "dir_path": result_path_opt.as_ref().and_then(|p| p.parent()).map(|p| p.to_string_lossy().to_string()),
                        "promoted_change": null,
                    }),
                );
                0
            }
        };

        let rec = &mut records[resolved_idx];
        let effective_result_path = result_path_opt.or_else(|| {
            rec.get("result_file")
                .and_then(|v| v.as_str())
                .map(PathBuf::from)
                .filter(|p| p.is_file())
                .or_else(|| {
                    rec.get("dir_path")
                        .and_then(|v| v.as_str())
                        .map(|d| PathBuf::from(d).join("result.md"))
                        .filter(|p| p.is_file())
                })
        });

        let (parsed_title, parsed_summary, parsed_slug) = effective_result_path
            .as_ref()
            .and_then(|p| fs::read_to_string(p).ok())
            .map(|md| Self::parse_discovery_result_md(&md))
            .unwrap_or((None, None, None));

        if let Some(obj) = rec.as_object_mut() {
            if let Some(rp) = effective_result_path {
                obj.insert(
                    "result_file".to_string(),
                    serde_json::Value::String(rp.to_string_lossy().to_string()),
                );
            }
            if let Some(t) = final_title
                .filter(|s| !s.trim().is_empty())
                .or(parsed_title)
            {
                obj.insert("final_title".to_string(), serde_json::Value::String(t));
            }
            if let Some(sum) = final_summary
                .filter(|s| !s.trim().is_empty())
                .or(parsed_summary)
            {
                obj.insert("final_summary".to_string(), serde_json::Value::String(sum));
            }
            if let Some(slug) = suggested_slug
                .filter(|s| !s.trim().is_empty())
                .or(parsed_slug)
            {
                obj.insert("suggested_slug".to_string(), serde_json::Value::String(slug));
            }
            if let Some(pc) = promoted_change.filter(|s| !s.trim().is_empty()) {
                obj.insert("promoted_change".to_string(), serde_json::Value::String(pc));
                obj.insert(
                    "status".to_string(),
                    serde_json::Value::String("promoted".to_string()),
                );
            } else if let Some(st) = status.filter(|s| !s.trim().is_empty()) {
                obj.insert("status".to_string(), serde_json::Value::String(st));
            } else if !obj.contains_key("status") {
                obj.insert(
                    "status".to_string(),
                    serde_json::Value::String("ready".to_string()),
                );
            }
            obj.insert("updated_at".to_string(), serde_json::Value::from(now));
        }

        let updated_val = rec.clone();
        fs::write(&hist_path, serde_json::to_string_pretty(&records)?)?;
        self.mark_workspace_spec_dirty(workspace_id);
        self.notify_ui();
        Ok(updated_val)
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_spec_promote(
        &self,
        workspace_id: Uuid,
        actor: &str,
        slug: &str,
        title: Option<String>,
        summary: Option<String>,
        discovery_id: Option<String>,
        result_file: Option<String>,
        quick: bool,
    ) -> Result<serde_json::Value> {
        let cfg = self.workspace_flow_config(workspace_id);
        let spec_root = cfg
            .spec_root
            .clone()
            .or_else(|| self.resolve_default_spec_root(workspace_id))
            .context("未找到有效的 OpenSpec 根目录，请在项目“协同与规范设置”中配置")?;

        let created = create_openspec_change_ex(&spec_root, slug, quick)?;
        let proposal_path = spec_root
            .join("openspec")
            .join("changes")
            .join(&created)
            .join("proposal.md");

        let result_md = result_file
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .and_then(|p| fs::read_to_string(p).ok());

        if title.is_some() || summary.is_some() || result_md.is_some() {
            let mut content = String::new();
            let heading = title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&created);
            content.push_str(&format!("# {heading}\n\n"));
            if let Some(sum) = summary.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                content.push_str(&format!("## Why / 需求概述\n\n{sum}\n\n"));
            }
            if let Some(md) = result_md.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                content.push_str("## 孵化结论与需求细化\n\n");
                content.push_str(md);
                content.push('\n');
            }
            let _ = fs::write(&proposal_path, content);
        }

        if let Ok(mut map) = self.workspaces.lock() {
            let ws = map.entry(workspace_id).or_default();
            let mut new_cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
            new_cfg.mode = if quick {
                FlowMode::Quick
            } else {
                FlowMode::SpecDriven
            };
            new_cfg.spec_root = Some(spec_root.clone());
            new_cfg.active_change = Some(created.clone());
            new_cfg.flow_bind_gen = new_cfg.flow_bind_gen.saturating_add(1);
            ws.flow_bind_gen = new_cfg.flow_bind_gen;
            ws.flow_config = Some(new_cfg.clone());
            ws.last_spec_fingerprint = 0;
            self.save_flow_config_disk(workspace_id, &new_cfg);
            Self::cancel_pending_code_reviews_locked(
                &self.arbiter_home,
                &self.pending_code_reviews,
                workspace_id,
                ws,
                CancelScope::ChangeSwitched {
                    new_change_key: active_overlay_key(&new_cfg),
                },
                "工作区已切换至新变更，取消旧待投递审查",
            );
            self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        }

        let _ = self.handle_discovery_sync(
            workspace_id,
            actor,
            discovery_id,
            Some("promoted".to_string()),
            title,
            summary,
            Some(created.clone()),
            result_file,
            Some(created.clone()),
        );
        self.refresh_workspace_prompt_files(workspace_id);
        self.notify_ui();

        Ok(serde_json::json!({
            "slug": created,
            "spec_root": spec_root,
            "proposal_path": proposal_path,
        }))
    }

    fn resolve_default_spec_root(&self, workspace_id: Uuid) -> Option<PathBuf> {
        let store_guard = self.store.lock().ok()?;
        let store_arc = store_guard.as_ref()?;
        let store = store_arc.lock().ok()?;
        let ws = store.get_workspace(workspace_id)?;
        let proj = store.get_project(ws.project_id)?;
        if let Some(hub) = &proj.spec_hub {
            return Some(hub.path.clone());
        }
        if proj.root_path.join("openspec").is_dir() {
            return Some(proj.root_path.clone());
        }
        if let Some(first) = proj
            .discovered_repos
            .iter()
            .find(|r| r.abs_path.join("openspec").is_dir())
        {
            return Some(first.abs_path.clone());
        }
        Some(proj.root_path.clone())
    }
    fn parse_discovery_result_md(md: &str) -> (Option<String>, Option<String>, Option<String>) {
    let mut title = None;
    let mut slug = None;
    let mut summary_lines = Vec::new();
    for line in md.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if title.is_none() {
            if let Some(h) = trimmed.strip_prefix("# ") {
                let clean = h.trim();
                if !clean.is_empty() {
                    title = Some(clean.to_string());
                    continue;
                }
            }
        }
        let lower = trimmed.to_ascii_lowercase();
        if slug.is_none()
            && (lower.starts_with("slug:")
                || lower.starts_with("- slug:")
                || lower.starts_with("suggested_slug:"))
        {
            if let Some((_, val)) = trimmed.split_once(':') {
                let s = val.trim().trim_matches('`').to_string();
                if !s.is_empty() {
                    slug = Some(s);
                    continue;
                }
            }
        }
        if !trimmed.starts_with('#') && !trimmed.starts_with("<!--") && summary_lines.len() < 4 {
            summary_lines.push(trimmed.to_string());
        }
    }
    let summary = if summary_lines.is_empty() {
        None
    } else {
        let joined = summary_lines.join(" ");
        Some(joined.chars().take(240).collect())
    };
    (title, summary, slug)
    }

    // ==================== 辅助持久化 ====================

    fn append_timeline_disk(
        arbiter_home: &Path,
        timeline: &mut Vec<TimelineEvent>,
        ev: TimelineEvent,
    ) {
        let dir = arbiter_home
            .join("workspaces")
            .join(ev.workspace_id.to_string());
        let _ = fs::create_dir_all(&dir);
        if let Ok(line) = serde_json::to_string(&ev)
            && let Ok(mut file) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("swarm-timeline.jsonl"))
        {
            let _ = writeln!(file, "{line}");
        }
        timeline.push(ev);
    }

    fn inbox_file_path(arbiter_home: &Path, workspace_id: Uuid) -> PathBuf {
        arbiter_home
            .join("workspaces")
            .join(workspace_id.to_string())
            .join("inboxes.json")
    }

    /// 落盘失败仅记日志并返回 `false`，调用方据此回滚入队
    fn save_inboxes_disk_locked(
        arbiter_home: &Path,
        workspace_id: Uuid,
        ws_state: &WorkspaceSwarmState,
    ) -> bool {
        match Self::try_save_inboxes_disk_locked(arbiter_home, workspace_id, ws_state) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("[arbiter-swarm] {e:#}");
                false
            }
        }
    }

    fn try_save_inboxes_disk_locked(
        arbiter_home: &Path,
        workspace_id: Uuid,
        ws_state: &WorkspaceSwarmState,
    ) -> Result<()> {
        let path = Self::inbox_file_path(arbiter_home, workspace_id);
        let all_empty = ws_state.in_flight.is_empty() && ws_state.inboxes.values().all(VecDeque::is_empty);
        if all_empty && ws_state.auto_hop_count == 0 && !ws_state.circuit_broken {
            return match fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(err) => Err(err).with_context(|| format!("清理空 inboxes.json 失败: {}", path.display())),
            };
        }
        let mut non_empty_inboxes: HashMap<String, VecDeque<PendingMessage>> = ws_state
            .inboxes
            .iter()
            .filter(|(_, q)| !q.is_empty())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (name, in_flight) in &ws_state.in_flight {
            let mut message = in_flight.message.clone();
            message.submission_uncertain = true;
            non_empty_inboxes.entry(name.clone()).or_default().push_front(message);
        }
        let snapshot = PersistedWorkspaceInbox {
            inboxes: non_empty_inboxes,
            auto_hop_count: ws_state.auto_hop_count,
            circuit_broken: ws_state.circuit_broken,
            updated_at_unix: now_unix().max(0) as u64,
        };
        let bytes = serde_json::to_vec_pretty(&snapshot)?;
        arbiter_workspace::atomic_write_bytes(&path, &bytes, false)
            .with_context(|| format!("写入 inboxes.json 失败: {}", path.display()))
    }

    fn reset_auto_hop_locked(
        arbiter_home: &Path,
        workspace_id: Uuid,
        ws_state: &mut WorkspaceSwarmState,
    ) {
        ws_state.same_task_auto_hops.clear();
        if ws_state.auto_hop_count != 0 || ws_state.circuit_broken {
            ws_state.auto_hop_count = 0;
            ws_state.circuit_broken = false;
            Self::save_inboxes_disk_locked(arbiter_home, workspace_id, ws_state);
        }
    }

    fn collect_all_known_workspace_ids(&self, extra: &HashSet<Uuid>) -> HashSet<Uuid> {
        let mut ids: HashSet<Uuid> = extra.iter().copied().collect();
        if let Ok(store_guard) = self.store.lock()
            && let Some(store_arc) = store_guard.as_ref()
            && let Ok(store) = store_arc.lock()
        {
            for ws in &store.registry.workspaces {
                ids.insert(ws.id);
            }
        }
        if let Ok(map) = self.workspaces.lock() {
            ids.extend(map.keys().copied());
        }
        let ws_root = self.arbiter_home.join("workspaces");
        if let Ok(entries) = fs::read_dir(&ws_root) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir()
                    && p.join("inboxes.json").is_file()
                    && let Some(name) = p.file_name().and_then(|n| n.to_str())
                    && let Ok(ws_id) = Uuid::parse_str(name)
                {
                    ids.insert(ws_id);
                }
            }
        }
        ids
    }

    fn restore_all_workspace_inboxes(&self, attached_workspaces: &HashSet<Uuid>) {
        let all_ws_ids = self.collect_all_known_workspace_ids(attached_workspaces);
        let mut restored_any = false;
        if let Ok(mut map) = self.workspaces.lock() {
            for ws_id in all_ws_ids {
                let inbox_path = Self::inbox_file_path(&self.arbiter_home, ws_id);
                let raw = match fs::read_to_string(&inbox_path) {
                    Ok(raw) => raw,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        self.clear_orphaned_pending_critic_locked(ws_id, map.entry(ws_id).or_default(), &HashSet::new());
                        continue;
                    }
                    Err(err) => {
                        eprintln!(
                            "[arbiter-swarm] 读取 inboxes.json ({}) 失败: {err}",
                            inbox_path.display()
                        );
                        continue;
                    }
                };
                let persisted = match serde_json::from_str::<PersistedWorkspaceInbox>(&raw) {
                    Ok(parsed) => parsed,
                    Err(err) => {
                        eprintln!(
                            "[arbiter-swarm] 解析 inboxes.json ({}) 失败，将降级为空队列: {err}",
                            inbox_path.display()
                        );
                        continue;
                    }
                };

                let ws_state = map.entry(ws_id).or_default();
                let disk_saved = if ws_state.saved_terminals.is_none() {
                    Some(Self::load_saved_terminals_disk_only(
                        &self.arbiter_home,
                        ws_id,
                    ))
                } else {
                    None
                };
                let saved_slice: &[SavedTerminalEntry] = ws_state
                    .saved_terminals
                    .as_deref()
                    .or(disk_saved.as_deref())
                    .unwrap_or(&[]);

                let mut valid_agents: HashSet<String> = ws_state
                    .terminals
                    .iter()
                    .map(|t| t.agent_name.clone())
                    .collect();
                for entry in saved_slice {
                    valid_agents.insert(entry.agent_name.clone());
                }

                let raw_count = persisted.inboxes.len();
                let mut dropped = false;
                let mut filtered = HashMap::new();
                let mut queued_critics = HashSet::new();
                for (agent, mut queue) in persisted.inboxes {
                    if ws_state.in_flight.contains_key(&agent) {
                        // 同进程失败重启恢复时，正在运行的 worker 仍拥有领取的消息。
                        queue = ws_state.inboxes.remove(&agent).unwrap_or_default();
                    }
                    let needs_review = queue.front().is_some_and(|message| message.submission_uncertain);
                    // 未确认落盘的审查包不可因终端失活被误弃，交给对账处理
                    let has_pending_commit = queue.iter().any(|message| message.pending_overlay_commit);
                    let needs_review = needs_review || has_pending_commit;
                    if has_pending_commit {
                        ws_state.needs_review_commit_reconcile = true;
                        self.any_review_commit_reconcile_pending.store(true, Ordering::Relaxed);
                    }
                    if queue.is_empty() || (!valid_agents.contains(&agent) && !needs_review) {
                        dropped = true;
                        continue;
                    }
                    let before = queue.len();
                    queue.retain(|msg| match &msg.delivery_meta {
                        Some(PendingDeliveryMeta::CodeReview { .. }) => false,
                        Some(PendingDeliveryMeta::DesignCritic(disp)) => {
                            disp.agent_name == agent
                                && Self::validate_critic_dispatch_locked(&self.arbiter_home, ws_id, ws_state, disp)
                                && queued_critics.insert(disp.dispatch_id)
                        }
                        None => {
                            let body = msg.content.trim_start();
                            msg.review_dispatch_id.is_some()
                                || (!body.starts_with("[Spec 任务待审查 · #")
                                    && !body.starts_with("[方案挑刺 (Design Critic)]"))
                        }
                    });
                    if queue.len() != before {
                        dropped = true;
                        eprintln!(
                            "[arbiter-swarm] 工作区 {ws_id} 已撤销 @{agent} 的 {} 条在途审查消息；请从看板重新派发",
                            before - queue.len()
                        );
                    }
                    if queue.is_empty() {
                        continue;
                    }
                    filtered.insert(agent, queue);
                }
                if filtered.len() != raw_count {
                    dropped = true;
                }

                ws_state.inboxes = filtered;
                ws_state.auto_hop_count = persisted.auto_hop_count;
                ws_state.circuit_broken = persisted.circuit_broken;
                for flight in ws_state.in_flight.values() {
                    if let Some(PendingDeliveryMeta::DesignCritic(disp)) = &flight.message.delivery_meta {
                        queued_critics.insert(disp.dispatch_id);
                    }
                }
                self.clear_orphaned_pending_critic_locked(ws_id, ws_state, &queued_critics);
                if dropped {
                    Self::save_inboxes_disk_locked(&self.arbiter_home, ws_id, ws_state);
                }
                if !ws_state.inboxes.is_empty() || ws_state.circuit_broken {
                    restored_any = true;
                }
            }
        }
        if restored_any {
            self.notify_ui();
        }
    }

    /// A pending marker with no durable packet cannot be submitted safely after restart.
    fn clear_orphaned_pending_critic_locked(
        &self, ws_id: Uuid, ws: &mut WorkspaceSwarmState, queued: &HashSet<u64>,
    ) {
        let Ok(cfg) = self.review_flow_config_locked(ws_id, ws) else { return };
        let key = active_overlay_key(&cfg);
        let overlay = ws.flow_overlays.get(&key).cloned()
            .unwrap_or_else(|| Self::read_overlay_disk(&self.arbiter_home, ws_id, &key));
        let Some(disp) = overlay.active_critic_dispatch.as_ref() else { return };
        if disp.state != CriticDispatchState::PendingCommit || queued.contains(&disp.dispatch_id)
        {
            return;
        }
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, ws_id, ws, &key);
        if let Some(disp) = overlay.active_critic_dispatch.take()
            && overlay.design_critic_dispatched_version == Some(disp.proposal_version)
            && overlay.design_critic_dispatched_design_rev == Some(disp.design_revision)
            && overlay.design_critic_dispatched_agent.as_deref() == Some(&disp.agent_name)
        {
            overlay.design_critic_dispatched_version = None;
            overlay.design_critic_dispatched_design_rev = None;
            overlay.design_critic_dispatched_agent = None;
        }
        Self::save_overlay_disk(&self.arbiter_home, ws_id, &key, overlay);
    }

    fn make_wakeup_cb(&self) -> Option<Arc<dyn Fn() + Send + Sync>> {
        let seq_ref = self.pty_activity_seq.clone();
        let user_cb = self.ui_wakeup.read().ok().and_then(|g| g.clone());
        Some(Arc::new(move || {
            seq_ref.fetch_add(1, Ordering::Relaxed);
            if let Some(cb) = &user_cb {
                cb();
            }
        }))
    }

    /// 启动或恢复期：连接已存活 PTY Host，跨工作区幂等续接托管终端、回收残留孤儿并恢复 inboxes.json
    pub fn attach_all_live_host_terminals(&self) {
        let client = match PtyHostClient::connect_existing(&self.arbiter_home) {
            Ok(Some(c)) => {
                self.pty_host_degraded.store(false, Ordering::Release);
                if let Ok(mut guard) = self.pty_host.lock() {
                    *guard = Some(c.clone());
                }
                c
            }
            Ok(None) => {
                self.restore_all_workspace_inboxes(&HashSet::new());
                return;
            }
            Err(err) => {
                eprintln!("[arbiter-swarm] 探测已有 PTY Host 失败: {err:#}");
                self.restore_all_workspace_inboxes(&HashSet::new());
                return;
            }
        };

        let mut host_terms: Vec<HostTerminalInfo> = match client.list_terminals() {
            Ok(list) => list,
            Err(err) => {
                eprintln!("[arbiter-swarm] 枚举 PTY Host 终端失败: {err:#}");
                self.restore_all_workspace_inboxes(&HashSet::new());
                return;
            }
        };

        host_terms.sort_by(|a, b| {
            b.alive
                .cmp(&a.alive)
                .then_with(|| a.meta.created_at_unix.cmp(&b.meta.created_at_unix))
        });

        let ws_cwds: HashMap<Uuid, PathBuf> = {
            let mut cwds = HashMap::new();
            if let Ok(store_guard) = self.store.lock()
                && let Some(store_arc) = store_guard.as_ref()
                && let Ok(store) = store_arc.lock()
            {
                for ws in &store.registry.workspaces {
                    if let Some(proj) = store.get_project(ws.project_id) {
                        let mounted: Vec<PathBuf> = ws
                            .worktree_spec()
                            .map(|s| {
                                s.mounted_repos
                                    .iter()
                                    .map(|r| r.worktree_path.clone())
                                    .collect()
                            })
                            .unwrap_or_default();
                        let dir = arbiter_workspace::strip_windows_verbatim_prefix(
                            match mounted.as_slice() {
                                [repo] => repo.clone(),
                                _ => ws.effective_dir(proj).to_path_buf(),
                            },
                        );
                        cwds.insert(ws.id, dir);
                    }
                }
            }
            cwds
        };

        let mut saved_by_ws: HashMap<Uuid, Vec<SavedTerminalEntry>> = HashMap::new();
        for info in &host_terms {
            let ws_id = info.meta.workspace_id;
            saved_by_ws
                .entry(ws_id)
                .or_insert_with(|| self.load_saved_terminals(ws_id));
        }
        let pending_explores: HashMap<_, _> = saved_by_ws
            .keys()
            .filter_map(|&ws_id| {
                self.flow_get_overlay(ws_id)
                    .pending_amend_explore
                    .filter(|pending| !pending.ready)
                    .map(|pending| (ws_id, pending))
            })
            .collect();

        let provider_patterns = self
            .provider_approval_patterns
            .read()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        let provider_ready_patterns = self
            .provider_ready_patterns
            .read()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        let wakeup_cb = self.make_wakeup_cb();
        let active_ws = self.active_workspace_id();
        let mut attached_workspaces: HashSet<Uuid> = HashSet::new();
        let mut attached_any = false;
        let live_host_ids: HashSet<String> =
            host_terms.iter().map(|i| i.meta.terminal_id.to_string()).collect();

        for mut info in host_terms {
            let ws_id = info.meta.workspace_id;
            let tid = info.meta.terminal_id;
            let agent_name = info.meta.agent_name.clone();

            let already_exists = self.workspaces.lock().ok().is_some_and(|map| {
                map.get(&ws_id)
                    .is_some_and(|ws| ws.terminals.iter().any(|t| t.agent_name == agent_name))
            });
            if already_exists {
                let _ = client.kill_terminal(tid, Duration::from_millis(500));
                continue;
            }

            let matched_saved = saved_by_ws.get(&ws_id).and_then(|list| {
                list.iter()
                    .find(|e| e.host_terminal_id == Some(tid))
                    .or_else(|| list.iter().find(|e| e.agent_name == agent_name))
            });

            if matched_saved.is_none() && !info.alive {
                let _ = client.kill_terminal(tid, Duration::from_millis(500));
                continue;
            }

            let native_session = info.meta.session_id.as_deref().or_else(|| {
                matched_saved
                    .filter(|saved| saved.host_terminal_id == Some(tid))
                    .and_then(|saved| saved.session_id.as_deref())
            });
            let revalidate_amend_explore = info.meta.provider_id != "shell"
                && pending_explores.get(&ws_id).is_some_and(|pending| {
                    pending.matches_session(&agent_name, tid, native_session)
                });

            let approval_patterns = if !info.meta.approval_patterns.is_empty() {
                info.meta.approval_patterns.clone()
            } else {
                provider_patterns
                    .get(&info.meta.provider_id)
                    .cloned()
                    .unwrap_or_default()
            };

            if let Some(saved) = matched_saved {
                if info.meta.custom_title.is_none() && saved.custom_title.is_some() {
                    info.meta.custom_title = saved.custom_title.clone();
                }
                if saved.auto_titled && !info.meta.auto_titled && saved.session_title.is_some() {
                    info.meta.session_title = saved.session_title.clone();
                    info.meta.auto_titled = true;
                } else if info.meta.session_title.is_none() && saved.session_title.is_some() {
                    info.meta.session_title = saved.session_title.clone();
                }
                if info.meta.created_at_unix == 0 && saved.created_at_unix != 0 {
                    info.meta.created_at_unix = saved.created_at_unix;
                }
                if info.meta.phase_tag.is_none() && saved.phase_tag.is_some() {
                    info.meta.phase_tag = saved.phase_tag.clone();
                }
                if info.meta.session_id.is_none() && saved.session_id.is_some() {
                    info.meta.session_id = saved.session_id.clone();
                }
                if info.meta.model.is_none() && saved.model.is_some() {
                    info.meta.model = saved.model.clone();
                }
            }

            let fallback_cwd = ws_cwds.get(&ws_id).cloned().unwrap_or_else(|| {
                let raw = info.meta.cwd.trim();
                if raw.is_empty() {
                    PathBuf::from(".")
                } else {
                    arbiter_workspace::strip_windows_verbatim_prefix(PathBuf::from(raw))
                }
            });

            let ready_patterns = provider_ready_patterns
                .get(&info.meta.provider_id)
                .cloned()
                .unwrap_or_default();
            let attach_stop_hook = provider_has_stop_hook(&info.meta.provider_id);
            let is_active_ws = active_ws == Some(ws_id);
            let scrollback_lines = if is_active_ws {
                DEFAULT_SCROLLBACK_LINES
            } else {
                BACKGROUND_SCROLLBACK_LINES
            };
            match ManagedTerminal::attach_hosted(HostedAttachConfig {
                info,
                client: client.clone(),
                arbiter_home: self.arbiter_home.clone(),
                fallback_cwd,
                approval_patterns,
                ready_patterns,
                has_stop_hook: attach_stop_hook,
                revalidate_amend_explore,
                scrollback_lines,
                palette: self.terminal_palette.read().ok().and_then(|palette| *palette),
                on_wakeup: wakeup_cb.clone(),
            }) {
                Ok(term) => {
                    // 同进程重连不换牌：按 host_terminal_id 恢复原哈希；查不到则为升级前存量终端（Fail-Closed）
                    term.set_caller_token_hash(
                        self.load_terminal_caller_tokens()
                            .remove(&tid.to_string())
                            .filter(|e| e.workspace_id == ws_id && e.agent_name == agent_name)
                            .map(|e| e.caller_token_hash),
                    );
                    let mut duplicate_raced = false;
                    if let Ok(mut map) = self.workspaces.lock() {
                        let ws_state = map.entry(ws_id).or_default();
                        if ws_state.terminals.iter().any(|t| t.agent_name == agent_name) {
                            duplicate_raced = true;
                        } else {
                            if let Ok(rules) = self.terminal_trigger_rules.read() && !rules.is_empty() {
                                term.set_trigger_rules(&rules);
                            }
                            if let Some(palette) = self.terminal_palette.read().ok().and_then(|palette| *palette) {
                                term.set_palette(palette);
                            }
                            ws_state.terminals.push(term);
                            if !is_active_ws && ws_state.backgrounded_at.is_none() {
                                ws_state.backgrounded_at = Some(Instant::now());
                            }
                            attached_workspaces.insert(ws_id);
                            attached_any = true;
                        }
                    }
                    if duplicate_raced {
                        let _ = client.kill_terminal(tid, Duration::from_millis(500));
                    }
                }
                Err(err) => {
                    eprintln!(
                        "[arbiter-swarm] 附着托管终端 {tid} (@{agent_name}) 失败: {err:#}"
                    );
                }
            }
        }

        if !attached_workspaces.is_empty()
            && let Ok(mut map) = self.workspaces.lock()
        {
            for &ws_id in &attached_workspaces {
                if let Some(ws_state) = map.get_mut(&ws_id) {
                    self.save_terminals_disk(ws_id, ws_state);
                }
            }
        }

        // 清理宿主已不存在的失效令牌条目
        let mut tokens = self.load_terminal_caller_tokens();
        let before = tokens.len();
        tokens.retain(|id, _| live_host_ids.contains(id));
        if tokens.len() != before
            && let Err(e) = self.write_terminal_caller_tokens(&tokens)
        {
            eprintln!("[arbiter-swarm] 清理失效终端令牌失败: {e:#}");
        }

        self.restore_all_workspace_inboxes(&attached_workspaces);
        self.recover_stranded_review_dispatches();
        if attached_any {
            self.notify_ui();
        }
    }

    fn terminal_caller_tokens_path(&self) -> PathBuf {
        self.arbiter_home.join("run").join("terminal-caller-tokens.json")
    }

    fn load_terminal_caller_tokens(&self) -> HashMap<String, TerminalCallerTokenEntry> {
        fs::read_to_string(self.terminal_caller_tokens_path())
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    fn write_terminal_caller_tokens(
        &self,
        tokens: &HashMap<String, TerminalCallerTokenEntry>,
    ) -> Result<()> {
        arbiter_workspace::atomic_write_bytes(
            &self.terminal_caller_tokens_path(),
            &serde_json::to_vec_pretty(tokens)?,
            true,
        )
    }

    fn upsert_terminal_caller_token(
        &self,
        host_terminal_id: Uuid,
        workspace_id: Uuid,
        agent_name: &str,
        caller_token_hash: &str,
    ) -> Result<()> {
        let mut tokens = self.load_terminal_caller_tokens();
        tokens.insert(
            host_terminal_id.to_string(),
            TerminalCallerTokenEntry {
                workspace_id,
                agent_name: agent_name.to_string(),
                caller_token_hash: caller_token_hash.to_string(),
                created_at_unix: now_unix(),
            },
        );
        self.write_terminal_caller_tokens(&tokens)
    }

    /// 退出前无损脱离全部托管终端：同步终态元数据、落盘全工作区状态、通知 Host DetachAll 并释放写回线程
    pub fn detach_all(&self) {
        self.running.store(false, Ordering::SeqCst);
        self.detached_on_shutdown.store(true, Ordering::SeqCst);

        let all_terms: Vec<Arc<ManagedTerminal>> = self
            .workspaces
            .lock()
            .map(|map| {
                map.values()
                    .flat_map(|ws| ws.terminals.iter().cloned())
                    .collect()
            })
            .unwrap_or_default();

        for t in &all_terms {
            if t.is_hosted() {
                t.sync_host_meta();
            }
        }

        if let Ok(mut map) = self.workspaces.lock() {
            let ws_ids: Vec<Uuid> = map.keys().copied().collect();
            for ws_id in ws_ids {
                if let Some(ws_state) = map.get_mut(&ws_id) {
                    if !ws_state.terminals.is_empty() || self.is_workspace_restored(ws_id) {
                        self.save_terminals_disk(ws_id, ws_state);
                    }
                    Self::save_inboxes_disk_locked(&self.arbiter_home, ws_id, ws_state);
                }
            }
        }

        let client_opt = self.pty_host.lock().ok().and_then(|g| g.clone());
        if let Some(client) = client_opt
            && client.is_connected()
            && let Err(err) = client.detach_all(Duration::from_millis(1500))
        {
            eprintln!("[arbiter-swarm] PTY Host detach_all 失败: {err:#}");
        }

        for t in all_terms {
            t.detach();
        }
    }

    /// 重启拉起失败后回退：恢复巡检线程并重新附着全工作区托管终端
    pub fn recover_after_failed_detach(&self) {
        if !self.detached_on_shutdown.swap(false, Ordering::SeqCst) {
            return;
        }
        self.running.store(true, Ordering::SeqCst);

        let mut selected_by_ws: HashMap<Uuid, String> = HashMap::new();
        if let Ok(mut map) = self.workspaces.lock() {
            for (&ws_id, ws_state) in map.iter_mut() {
                if let Some(selected) = ws_state
                    .terminals
                    .iter()
                    .find(|t| t.is_hosted() && t.is_selected())
                {
                    selected_by_ws.insert(ws_id, selected.agent_name.clone());
                }
                ws_state.terminals.retain(|t| !t.is_hosted());
            }
        }
        if let Ok(mut guard) = self.pty_host.lock() {
            *guard = None;
        }

        if let Some(hub_arc) = self.self_weak.get().and_then(Weak::upgrade) {
            Self::start_scheduler_loop(hub_arc);
        }

        self.attach_all_live_host_terminals();

        if !selected_by_ws.is_empty()
            && let Ok(map) = self.workspaces.lock()
        {
            for (ws_id, agent_name) in selected_by_ws {
                if let Some(ws_state) = map.get(&ws_id)
                    && let Some(term) = ws_state
                        .terminals
                        .iter()
                        .find(|t| t.agent_name == agent_name)
                {
                    term.set_selected(true);
                }
            }
        }
        self.notify_ui();
    }

    /// 彻底终止全部终端、清理持久化排队队列并通知空闲 Host 退出
    pub fn kill_all(&self) {
        self.running.store(false, Ordering::SeqCst);
        self.detached_on_shutdown.store(false, Ordering::SeqCst);

        let all_terms: Vec<Arc<ManagedTerminal>> = if let Ok(mut map) = self.workspaces.lock() {
            let mut terms = Vec::new();
            for (&ws_id, ws_state) in map.iter_mut() {
                terms.extend(ws_state.terminals.iter().cloned());
                ws_state.inboxes.clear();
                ws_state.in_flight.clear();
                ws_state.forced_deliveries.clear();
                ws_state.auto_hop_count = 0;
                ws_state.circuit_broken = false;
                Self::save_inboxes_disk_locked(&self.arbiter_home, ws_id, ws_state);
            }
            terms
        } else {
            Vec::new()
        };

        for t in all_terms {
            t.kill();
        }

        let client_opt = self.pty_host.lock().ok().and_then(|mut g| g.take());
        if let Some(client) = client_opt
            && client.is_connected()
        {
            if let Err(err) = client.kill_all(Duration::from_millis(1500)) {
                eprintln!("[arbiter-swarm] PTY Host kill_all 失败: {err:#}");
            }
            if let Err(err) = client.shutdown_if_empty() {
                eprintln!("[arbiter-swarm] 请求 PTY Host 空闲退出失败: {err:#}");
            }
        }
    }

    pub fn shutdown_all(&self) {
        self.kill_all();
    }
}

impl Drop for SwarmHub {
    fn drop(&mut self) {
        if !self.detached_on_shutdown.load(Ordering::SeqCst) {
            self.kill_all();
        } else {
            self.running.store(false, Ordering::SeqCst);
        }
    }
}

const BUG_FIX_GROUP: &str = "Bug 修复（测试反馈）";
const BUG_REGRESSION_HEADER: &str = "## 3. Bug 回归用例（测试反馈）";

impl SwarmHub {
    /// 关联 Bug 处于「待归因/待分流/等产品改需求/修订中」时返回拒绝原因（派发、认领、并行开发共用）
    fn bug_dispatch_block(bugs: &[BugRecord], tasks: &[FlowTask], key: &str) -> Option<String> {
        bugs.iter()
            .find(|b| {
                b.fix_task_key.as_deref() == Some(key)
                    && matches!(
                        bug_stage(b, tasks),
                        "待归因" | "待分流" | "等产品改需求" | "修订中"
                    )
            })
            .map(|b| {
                format!(
                    "任务 #{key} 关联的 BUG-{} 处于「{}」，需先确认归因并完成方案修订后才能派发或认领",
                    b.id,
                    bug_stage(b, tasks)
                )
            })
    }

    /// `bugs/BUG-N.md` 所在的主业务仓变更目录（无业务仓时回落规范仓变更目录）
    fn bug_doc_dir(&self, workspace_id: Uuid, cfg: &WorkspaceFlowConfig) -> Option<PathBuf> {
        if cfg.mode == FlowMode::Scratch {
            return None;
        }
        let chg = cfg
            .active_change
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let (biz_repos, chg_id) = self.workspace_business_repos(workspace_id, cfg);
        match biz_repos.first() {
            Some((_, p)) => Some(resolve_subrepo_change_dir(p, chg, chg_id.as_deref())),
            None => cfg
                .spec_root
                .as_ref()
                .map(|r| r.join("openspec").join("changes").join(chg)),
        }
    }

    fn append_bug_doc_line(
        dir: &Path,
        bug_id: u32,
        at: i64,
        action: &str,
        actor: &str,
        note: &str,
    ) -> Result<()> {
        let path = dir.join("bugs").join(format!("BUG-{bug_id}.md"));
        let mut f = OpenOptions::new()
            .append(true)
            .open(&path)
            .with_context(|| format!("追加 Bug 文档失败: {}", path.display()))?;
        writeln!(f, "- [{at}] {action} @{actor}: {note}")?;
        Ok(())
    }

    fn append_bug_regression_case(dir: &Path, case: &str) -> Result<()> {
        let path = dir.join("test-plan.md");
        let raw = fs::read_to_string(&path).unwrap_or_default();
        let mut lines: Vec<String> = raw.lines().map(str::to_string).collect();
        let case_lines: Vec<String> = case.trim_end().lines().map(str::to_string).collect();
        if let Some(h) = lines.iter().position(|l| l.trim() == BUG_REGRESSION_HEADER) {
            let end = lines
                .iter()
                .enumerate()
                .skip(h + 1)
                .find(|(_, l)| l.trim_start().starts_with("# ") || l.trim_start().starts_with("## "))
                .map_or(lines.len(), |(i, _)| i);
            let mut at = end;
            while at > h + 1 && lines[at - 1].trim().is_empty() {
                at -= 1;
            }
            for (i, l) in case_lines.into_iter().enumerate() {
                lines.insert(at + i, l);
            }
        } else {
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(BUG_REGRESSION_HEADER.to_string());
            lines.push(String::new());
            lines.extend(case_lines);
        }
        let mut out = lines.join("\n");
        out.push('\n');
        fs::write(&path, out).with_context(|| format!("写入 test-plan.md 失败: {}", path.display()))
    }

    /// 写入规范校验结果快照（`source` 为 `ui` 或 `ctl`）
    pub fn set_validate_snapshot(
        &self,
        workspace_id: Uuid,
        ok: bool,
        report: String,
        fingerprint: u64,
        docs_sha256: Option<String>,
        source: &str,
    ) -> Result<()> {
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        overlay.validate_snapshot = Some(ValidateSnapshot {
            ok,
            report,
            fingerprint,
            docs_sha256,
            at: now_unix_ts(),
            source: source.to_string(),
        });
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(())
    }

    /// 记录方案挑刺结论（兼容入口）：委托至 `flow_critic_verdict_ex`
    pub fn flow_critic_verdict(
        &self,
        workspace_id: Uuid,
        outcome: CriticOutcome,
        summary: String,
        reporter: &str,
    ) -> Result<CriticVerdict> {
        self.flow_critic_verdict_ex(
            workspace_id,
            outcome,
            summary,
            reporter,
            None,
            None,
            None,
            None,
        )
    }

    /// 记录方案挑刺结论并核验唯一在途 `Committed` 派发令牌，核验通过后原子置 `Consumed`
    #[allow(clippy::too_many_arguments)]
    pub fn flow_critic_verdict_ex(
        &self,
        workspace_id: Uuid,
        outcome: CriticOutcome,
        summary: String,
        reporter: &str,
        expected_change_key: Option<&str>,
        expected_proposal_version: Option<u32>,
        expected_design_revision: Option<u32>,
        dispatch_id: Option<u64>,
    ) -> Result<CriticVerdict> {
        let reporter_clean = reporter.trim().trim_start_matches('@').to_string();
        if reporter_clean.is_empty() {
            bail!("挑刺结论上报人不能为空");
        }
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let bind_gen = cfg.flow_bind_gen.max(ws.flow_bind_gen);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        if overlay.design_sync_in_progress {
            bail!("方案正在同步重算中，拒收过时挑刺结论");
        }
        let version = crate::flow::critic_version(overlay);
        let design_revision = overlay.design_revision;
        if let Some(exp_chg) = expected_change_key.map(str::trim).filter(|s| !s.is_empty())
            && exp_chg != skey
        {
            bail!("挑刺结论变更键失配（收到 `{exp_chg}`，当前 `{skey}`），拒收过时结论");
        }
        if let Some(exp_pv) = expected_proposal_version
            && exp_pv != version
        {
            bail!("挑刺结论提案版本失配（收到 v{exp_pv}，当前 v{version}），拒收过时结论");
        }
        if let Some(exp_dr) = expected_design_revision
            && exp_dr != design_revision
        {
            bail!("挑刺结论方案修订失配（收到 rev {exp_dr}，当前 rev {design_revision}），拒收过时结论");
        }

        if let Some(ref mut disp) = overlay.active_critic_dispatch {
            if disp.state != CriticDispatchState::Committed {
                bail!("当前无已提交未消费的方案挑刺派发令牌（state={:?}），拒收挑刺结论", disp.state);
            }
            if disp.change_key != skey {
                bail!(
                    "挑刺派发令牌变更已切换（令牌 `{}` != 当前 `{skey}`），拒收迟到结论",
                    disp.change_key
                );
            }
            if disp.bind_gen != bind_gen {
                bail!(
                    "工作区变更绑定代次已更新（令牌 {} != 当前 {bind_gen}），拒收历史绑定迟到结论",
                    disp.bind_gen
                );
            }
            if (disp.proposal_version, disp.design_revision) != (version, design_revision) {
                bail!(
                    "方案已升版（令牌 ({}, {}) != 当前 ({version}, {design_revision})），拒收旧版本迟到结论",
                    disp.proposal_version,
                    disp.design_revision
                );
            }
            if disp.agent_name != reporter_clean {
                bail!(
                    "非本轮指定挑刺终端（期望 @{}，收到 @{reporter_clean}），拒收越权上报",
                    disp.agent_name
                );
            }
            if let Some(id) = dispatch_id {
                if id != disp.dispatch_id {
                    bail!(
                        "挑刺派发令牌 ID 失配（收到 {id}，期望 {}），拒收过时结论",
                        disp.dispatch_id
                    );
                }
            } else if disp.require_explicit_dispatch_id {
                bail!(
                    "@{reporter_clean} 曾派发过方案挑刺，请附带 `--dispatch-id {}` 显式上报结论，拒绝裸命令",
                    disp.dispatch_id
                );
            }
            disp.state = CriticDispatchState::Consumed;
        } else {
            if dispatch_id.is_some() {
                bail!("当前不存在可匹配的在途方案挑刺派发记录，拒收带 --dispatch-id 的结论");
            }
            if let Some(expected_agent) = overlay.design_critic_dispatched_agent.as_deref()
                && expected_agent != reporter_clean
            {
                bail!("非本轮指定挑刺终端（期望 @{expected_agent}，收到 @{reporter_clean}），拒收越权上报");
            }
            overlay.active_critic_dispatch = Some(PersistedCriticDispatch {
                dispatch_id: 0,
                change_key: skey.clone(),
                proposal_version: version,
                design_revision,
                bind_gen,
                agent_name: reporter_clean.clone(),
                state: CriticDispatchState::Consumed,
                require_explicit_dispatch_id: true,
            });
        }

        let now = now_unix_ts();
        let verdict = CriticVerdict {
            version,
            design_revision,
            outcome,
            summary: summary.trim().to_string(),
            reporter: reporter_clean.clone(),
            at: now,
            suppress_auto_replan: false,
        };
        let (from_step, to_step, kind, default_note) = match outcome {
            CriticOutcome::Pass => (
                3,
                4,
                StageFlowKind::Advance,
                format!("已完成方案挑刺审查（v{version}）"),
            ),
            CriticOutcome::Block => (
                4,
                3,
                StageFlowKind::Rollback,
                format!("方案挑刺未通过（v{version}），退回修订"),
            ),
        };
        overlay.design_critic_reviewed_version = (outcome == CriticOutcome::Pass).then_some(version);
        overlay.design_critic_reviewed_design_rev =
            (outcome == CriticOutcome::Pass).then_some(design_revision);
        overlay.design_critic_verdict = Some(verdict.clone());
        overlay.pending_auto_critic_key = None;
        if outcome == CriticOutcome::Pass {
            overlay.auto_critic_replan_rounds = 0;
        }
        overlay.stage_history.push(StageFlowEvent {
            timestamp: now,
            stage: "design".to_string(),
            from_step,
            to_step,
            kind,
            actor: reporter_clean,
            note: if verdict.summary.is_empty() {
                default_note
            } else {
                verdict.summary.clone()
            },
            archive_source: None,
        });
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(verdict)
    }

    pub fn flow_bugs(&self, workspace_id: Uuid) -> (Vec<BugRecord>, Vec<FlowTask>) {
        let Ok(mut map) = self.workspaces.lock() else {
            return (Vec::new(), Vec::new());
        };
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        (overlay.bugs.clone(), overlay.tasks.clone())
    }

    /// 提报 Bug：先写 `bugs/BUG-N.md`，写盘成功后才创建 overlay 记录
    pub fn flow_bug_add(
        &self,
        workspace_id: Uuid,
        title: String,
        severity: BugSeverity,
        related_task: Option<String>,
        body: String,
        attachments: Vec<String>,
        reporter: &str,
    ) -> Result<BugRecord> {
        let title = title.trim().to_string();
        if title.is_empty() {
            bail!("Bug 标题不能为空");
        }
        let cfg = self.workspace_flow_config(workspace_id);
        let dir = self
            .bug_doc_dir(workspace_id, &cfg)
            .context("当前工作区未绑定 OpenSpec 变更，无法提报 Bug")?;
        let related_task = related_task
            .map(|s| s.trim().trim_start_matches('#').to_string())
            .filter(|s| !s.is_empty());

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        if let Some(rt) = related_task.as_deref()
            && !overlay.tasks.iter().any(|t| t.key == rt)
        {
            bail!("关联任务 #{rt} 不存在");
        }
        let id = overlay.next_bug_id.max(1);
        let now = now_unix_ts();
        let doc_path = format!("bugs/BUG-{id}.md");
        let attach_lines = if attachments.is_empty() {
            "（无）".to_string()
        } else {
            attachments
                .iter()
                .map(|a| format!("- {a}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let doc = format!(
            "# BUG-{id}：{title}\n\n- 严重级别: {}\n- 关联任务: {}\n- 提报人: @{reporter}\n- 提报时间: {now}\n\n## 描述\n\n{}\n\n## 附件\n\n{attach_lines}\n\n## 归因结论与修订记录\n\n- [{now}] reported @{reporter}: 提报 Bug，待归因\n",
            severity.as_str(),
            related_task.as_deref().unwrap_or("（无）"),
            if body.trim().is_empty() { "（无）" } else { body.trim() },
        );
        fs::create_dir_all(dir.join("bugs"))
            .and_then(|_| fs::write(dir.join(&doc_path), doc))
            .with_context(|| format!("写入 {} 失败", dir.join(&doc_path).display()))?;

        let bug = BugRecord {
            id,
            title,
            severity,
            related_task,
            reporter: reporter.to_string(),
            created_at: now,
            attachments,
            doc_path,
            triage: None,
            revision_pending: false,
            revision_dispatched_at: None,
            fix_task_key: None,
            closed_at: None,
            close_reason: None,
            history: vec![BugEvent {
                at: now,
                action: "reported".to_string(),
                actor: reporter.to_string(),
                note: "提报 Bug，待归因".to_string(),
            }],
            req_change_source: None,
            req_change_status: None,
            req_external_note: None,
            linked_proposal_version: None,
            linked_amendment_rev: None,
        };
        overlay.next_bug_id = id + 1;
        overlay.bugs.push(bug.clone());
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(bug)
    }

    /// 归因：`confirm=false` 仅写入建议（AI 上报），`confirm=true` 为用户确认/改判并触发分流
    pub fn flow_bug_triage(
        &self,
        workspace_id: Uuid,
        bug_id: u32,
        kind: BugKind,
        reason: String,
        actor: &str,
        confirm: bool,
    ) -> Result<BugRecord> {
        let actor_clean = actor.trim().trim_start_matches('@').to_string();
        let reason = reason.trim().to_string();
        if kind == BugKind::Invalid && confirm && reason.is_empty() {
            bail!("确认为非缺陷（invalid）必须填写原因");
        }
        let cfg = self.workspace_flow_config(workspace_id);
        let dir = self.bug_doc_dir(workspace_id, &cfg);

        let (bug, need_fix_task) = {
            let mut map = self
                .workspaces
                .lock()
                .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
            let ws = map.entry(workspace_id).or_default();
            let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
            let skey = active_overlay_key(&cfg);
            let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
            let bug = overlay
                .bugs
                .iter_mut()
                .find(|b| b.id == bug_id)
                .with_context(|| format!("未找到 BUG-{bug_id}"))?;
            if bug.closed_at.is_some() {
                bail!("BUG-{bug_id} 已关闭");
            }
            if !confirm && bug.triage.as_ref().is_some_and(|t| t.confirmed) {
                bail!("BUG-{bug_id} 归因已由用户确认，AI 建议不可覆盖");
            }
            let now = now_unix_ts();
            let prev = bug.triage.clone();
            let final_reason = if reason.is_empty() {
                prev.as_ref().map(|t| t.reason.clone()).unwrap_or_default()
            } else {
                reason
            };
            let suggested_by = match prev.as_ref() {
                Some(t) if confirm && !t.suggested_by.is_empty() => t.suggested_by.clone(),
                _ => actor_clean.clone(),
            };
            let (action, note) = if confirm {
                (
                    "triage_confirmed",
                    format!("确认归因 {}：{final_reason}", kind.as_str()),
                )
            } else {
                (
                    "triage_suggested",
                    format!("归因建议 {}：{final_reason}", kind.as_str()),
                )
            };
            // 先写文档，成功后再改内存，失败不留半成品
            if let Some(d) = dir.as_deref() {
                Self::append_bug_doc_line(d, bug_id, now, action, &actor_clean, &note)?;
            }
            bug.triage = Some(BugTriage {
                kind,
                reason: final_reason.clone(),
                suggested_by,
                confirmed: confirm,
                confirmed_at: confirm.then_some(now),
            });
            if confirm {
                bug.revision_pending = matches!(kind, BugKind::Design | BugKind::Requirement);
                if kind != BugKind::Design && kind != BugKind::Requirement {
                    bug.revision_dispatched_at = None;
                }
                if kind == BugKind::Invalid {
                    bug.closed_at = Some(now);
                    bug.close_reason = Some(final_reason.clone());
                }
            }
            bug.history.push(BugEvent {
                at: now,
                action: action.to_string(),
                actor: actor_clean.clone(),
                note,
            });
            let need_fix = confirm && kind == BugKind::Impl && bug.fix_task_key.is_none();
            let bug = bug.clone();
            let snap = overlay.clone();
            Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
            self.mark_workspace_spec_dirty_locked(workspace_id, ws);
            (bug, need_fix)
        };

        // 实现缺陷：确认后在 tasks.md「Bug 修复（测试反馈）」分组末尾追加修复任务并回填 fix_task_key
        let bug = if need_fix_task {
            let rel = bug
                .related_task
                .as_deref()
                .map(|t| format!("（关联 #{t}）"))
                .unwrap_or_default();
            let title = format!(
                "[Bug][{}] 修复 BUG-{}：{}{rel}",
                bug.severity.as_str(),
                bug.id,
                bug.title
            );
            self.flow_add_task_with_bug(
                workspace_id,
                Some(BUG_FIX_GROUP),
                title,
                None,
                None,
                Vec::new(),
                &actor_clean,
                Some(bug_id),
            )?;
            self.flow_bugs(workspace_id)
                .0
                .into_iter()
                .find(|b| b.id == bug_id)
                .context("Bug 记录丢失")?
        } else {
            bug
        };
        self.notify_ui();
        Ok(bug)
    }

    /// 修复中升级：直接置为已确认方案缺陷并待修订
    pub fn flow_bug_escalate(
        &self,
        workspace_id: Uuid,
        bug_id: u32,
        reason: String,
        actor: &str,
    ) -> Result<BugRecord> {
        let reason = reason.trim().to_string();
        if reason.is_empty() {
            bail!("升级为方案缺陷必须填写原因");
        }
        let actor_clean = actor.trim().trim_start_matches('@').to_string();
        let cfg = self.workspace_flow_config(workspace_id);
        let dir = self.bug_doc_dir(workspace_id, &cfg);
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let bug = overlay
            .bugs
            .iter_mut()
            .find(|b| b.id == bug_id)
            .with_context(|| format!("未找到 BUG-{bug_id}"))?;
        if bug.closed_at.is_some() {
            bail!("BUG-{bug_id} 已关闭");
        }
        let now = now_unix_ts();
        let note = format!("修复中升级为方案缺陷：{reason}");
        if let Some(d) = dir.as_deref() {
            Self::append_bug_doc_line(d, bug_id, now, "escalated", &actor_clean, &note)?;
        }
        bug.triage = Some(BugTriage {
            kind: BugKind::Design,
            reason,
            suggested_by: actor_clean.clone(),
            confirmed: true,
            confirmed_at: Some(now),
        });
        bug.revision_pending = true;
        bug.revision_dispatched_at = None;
        bug.history.push(BugEvent {
            at: now,
            action: "escalated".to_string(),
            actor: actor_clean,
            note,
        });
        let bug = bug.clone();
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(bug)
    }

    /// 记录一次方案/需求修订派发：清除挑刺结论与已审查版本，并给同类待修订 Bug 写 `revision_dispatched_at`；
    /// 返回本次纳入修订的 Bug 编号（为空时不改动任何状态）
    pub fn flow_record_revision_dispatch(
        &self,
        workspace_id: Uuid,
        kind: BugKind,
        actor: &str,
    ) -> Result<Vec<u32>> {
        let actor_clean = actor.trim().trim_start_matches('@').to_string();
        let cfg = self.workspace_flow_config(workspace_id);
        let dir = self.bug_doc_dir(workspace_id, &cfg);
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let now = now_unix_ts();
        let ids: Vec<u32> = overlay
            .bugs
            .iter()
            .filter(|b| {
                b.closed_at.is_none()
                    && b.revision_pending
                    && b.triage
                        .as_ref()
                        .is_some_and(|t| t.confirmed && t.kind == kind)
                    && (kind != BugKind::Requirement
                        || matches!(
                            b.req_change_status,
                            Some(
                                BugReqChangeStatus::LocalAmending
                                    | BugReqChangeStatus::ProposalSynced
                            )
                        ))
            })
            .map(|b| b.id)
            .collect();
        if ids.is_empty() {
            return Ok(ids);
        }
        // 先写全部文档，成功后再改内存
        if let Some(d) = dir.as_deref() {
            for id in &ids {
                Self::append_bug_doc_line(d, *id, now, "revision_dispatched", &actor_clean, "已派发方案修订")?;
            }
        }
        for b in overlay.bugs.iter_mut().filter(|b| ids.contains(&b.id)) {
            b.revision_dispatched_at = Some(now);
            b.history.push(BugEvent {
                at: now,
                action: "revision_dispatched".to_string(),
                actor: actor_clean.clone(),
                note: "已派发方案修订".to_string(),
            });
        }
        overlay.design_critic_verdict = None;
        overlay.design_critic_reviewed_version = None;
        overlay.design_critic_reviewed_design_rev = None;
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(ids)
    }

    /// 新增任务并（可选）关联 Bug：校验 Bug 存在且未关闭，默认分组为「Bug 修复（测试反馈）」，回填 `fix_task_key`
    #[allow(clippy::too_many_arguments)]
    pub fn flow_add_task_with_bug(
        &self,
        workspace_id: Uuid,
        group: Option<&str>,
        title: String,
        assignee: Option<String>,
        reviewer: Option<String>,
        depends_on: Vec<String>,
        actor: &str,
        bug_id: Option<u32>,
    ) -> Result<FlowTask> {
        let Some(bid) = bug_id else {
            return self.flow_add_task(workspace_id, group, title, assignee, reviewer, depends_on, actor);
        };
        let bug = self
            .flow_bugs(workspace_id)
            .0
            .into_iter()
            .find(|b| b.id == bid)
            .with_context(|| format!("未找到 BUG-{bid}"))?;
        if bug.closed_at.is_some() {
            bail!("BUG-{bid} 已关闭");
        }
        if !bug.triage.as_ref().is_some_and(|t| t.confirmed) {
            bail!("BUG-{bid} 归因尚未经用户确认，不能创建修复任务");
        }
        if let Some(k) = bug.fix_task_key.as_deref() {
            bail!("BUG-{bid} 已关联修复任务 #{k}，不可重复创建");
        }
        let group = group
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(BUG_FIX_GROUP);
        let task = self.flow_add_task(
            workspace_id,
            Some(group),
            title,
            assignee,
            reviewer,
            depends_on,
            actor,
        )?;

        let actor_clean = actor.trim().trim_start_matches('@').to_string();
        let cfg = self.workspace_flow_config(workspace_id);
        let dir = self.bug_doc_dir(workspace_id, &cfg);
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        if let Some(b) = overlay.bugs.iter_mut().find(|b| b.id == bid) {
            let now = now_unix_ts();
            let note = format!("关联修复任务 #{}", task.key);
            b.fix_task_key = Some(task.key.clone());
            b.history.push(BugEvent {
                at: now,
                action: "fix_task_linked".to_string(),
                actor: actor_clean.clone(),
                note: note.clone(),
            });
            // 先回填并落盘 fix_task_key（任务已写入 tasks.md），再追加文档
            let snap = overlay.clone();
            Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
            self.mark_workspace_spec_dirty_locked(workspace_id, ws);
            if let Some(d) = dir.as_deref() {
                Self::append_bug_doc_line(d, bid, now, "fix_task_linked", &actor_clean, &note)?;
            }
        }
        drop(map);
        self.notify_ui();
        Ok(task)
    }

    /// 追加多轮交付检查点记录并写入 StageDeliver 阶段流转事件
    pub fn flow_record_delivery(&self, workspace_id: Uuid, record: DeliveryRecord) -> Result<()> {
        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let ts = if record.timestamp > 0 {
            record.timestamp
        } else {
            now_unix_ts()
        };
        let note = if record.commit_subject.trim().is_empty() {
            format!("交付仓库 {}（{}）", record.repo_name, record.scope)
        } else {
            format!("{} · {}", record.repo_name, record.commit_subject.trim())
        };
        let stage = record.scope.clone();
        overlay.deliveries.push(record);
        overlay.stage_history.push(StageFlowEvent {
            timestamp: ts,
            stage,
            from_step: 0,
            to_step: 0,
            kind: StageFlowKind::StageDeliver,
            actor: "user".to_string(),
            note,
            archive_source: None,
        });
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(())
    }

    /// 标记需求类 Bug 的需求变更处理路径（路径 A 开发者改 / 路径 B 等产品改 / 提案同步）
    pub fn flow_mark_bug_req_path(
        &self,
        workspace_id: Uuid,
        bug_id: u32,
        source: BugReqChangeSource,
        status: BugReqChangeStatus,
        external_note: Option<&str>,
    ) -> Result<BugRecord> {
        let cfg = self.workspace_flow_config(workspace_id);
        let dir = self.bug_doc_dir(workspace_id, &cfg);
        let clean_note = external_note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let bug = overlay
            .bugs
            .iter_mut()
            .find(|b| b.id == bug_id)
            .with_context(|| format!("未找到 BUG-{bug_id}"))?;
        if bug.closed_at.is_some() {
            bail!("BUG-{bug_id} 已关闭");
        }
        if !bug
            .triage
            .as_ref()
            .is_some_and(|t| t.confirmed && t.kind == BugKind::Requirement)
        {
            bail!("BUG-{bug_id} 尚未确认归因为需求类缺陷（requirement）");
        }
        let now = now_unix_ts();
        let (action, event_note) = match status {
            BugReqChangeStatus::ExternalPending => (
                "req_external_pending",
                clean_note
                    .as_deref()
                    .map(|n| format!("标记为等产品改需求：{n}"))
                    .unwrap_or_else(|| "标记为等产品改需求".to_string()),
            ),
            BugReqChangeStatus::LocalAmending => (
                "req_local_amending",
                clean_note
                    .clone()
                    .unwrap_or_else(|| "进入站内需求修订".to_string()),
            ),
            BugReqChangeStatus::ProposalSynced => (
                "req_proposal_synced",
                clean_note
                    .clone()
                    .unwrap_or_else(|| "提案已同步".to_string()),
            ),
        };
        if let Some(d) = dir.as_deref() {
            Self::append_bug_doc_line(d, bug_id, now, action, "user", &event_note)?;
        }
        bug.req_change_source = Some(source);
        bug.req_change_status = Some(status);
        bug.req_external_note = clean_note;
        bug.revision_pending = true;
        bug.history.push(BugEvent {
            at: now,
            action: action.to_string(),
            actor: "user".to_string(),
            note: event_note,
        });
        let cloned = bug.clone();
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(cloned)
    }

    /// 将站内两段式需求变更精准绑定到指定 Bug 集合，不波及未绑定或等产品改的 Bug
    pub fn flow_bind_amend_source_bugs(
        &self,
        workspace_id: Uuid,
        bug_ids: &[u32],
        proposal_version: u32,
        amendment_rev: u32,
    ) -> Result<Vec<u32>> {
        let mut unique_ids = Vec::new();
        for &id in bug_ids {
            if !unique_ids.contains(&id) {
                unique_ids.push(id);
            }
        }
        if unique_ids.is_empty() {
            return Ok(Vec::new());
        }
        let cfg = self.workspace_flow_config(workspace_id);
        let dir = self.bug_doc_dir(workspace_id, &cfg);

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let mut cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let now = now_unix_ts();

        let matched_ids: Vec<u32> = overlay
            .bugs
            .iter()
            .filter(|b| {
                unique_ids.contains(&b.id)
                    && b.closed_at.is_none()
                    && b.triage
                        .as_ref()
                        .is_some_and(|t| t.confirmed && t.kind == BugKind::Requirement)
            })
            .map(|b| b.id)
            .collect();
        if matched_ids.is_empty() {
            return Ok(Vec::new());
        }

        let note = format!("绑定需求修订 v{proposal_version} (Rev {amendment_rev})");
        if let Some(d) = dir.as_deref() {
            for id in &matched_ids {
                Self::append_bug_doc_line(d, *id, now, "req_amend_bound", "user", &note)?;
            }
        }
        for b in overlay
            .bugs
            .iter_mut()
            .filter(|b| matched_ids.contains(&b.id))
        {
            if b.req_change_source.is_none() {
                b.req_change_source = Some(BugReqChangeSource::DeveloperAmend);
            }
            b.req_change_status = Some(BugReqChangeStatus::LocalAmending);
            b.linked_proposal_version = Some(proposal_version);
            b.linked_amendment_rev = Some(amendment_rev);
            b.revision_pending = true;
            b.history.push(BugEvent {
                at: now,
                action: "req_amend_bound".to_string(),
                actor: "user".to_string(),
                note: note.clone(),
            });
        }
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);

        let amend_idx = cfg
            .amendments
            .iter()
            .rposition(|a| a.revision == amendment_rev)
            .or_else(|| {
                (amendment_rev > 0 && amendment_rev as usize == cfg.amendments.len())
                    .then(|| cfg.amendments.len() - 1)
            });
        if let Some(idx) = amend_idx {
            let amend = &mut cfg.amendments[idx];
            for &bid in &matched_ids {
                if !amend.source_bug_ids.contains(&bid) {
                    amend.source_bug_ids.push(bid);
                }
            }
            ws.flow_config = Some(cfg.clone());
            self.save_flow_config_disk(workspace_id, &cfg);
        }

        drop(map);
        self.notify_ui();
        Ok(matched_ids)
    }

    /// 仅针对指定 Bug ID 列表记录修订派发时间并清除挑刺状态
    pub fn flow_record_revision_dispatch_for_bugs(
        &self,
        workspace_id: Uuid,
        bug_ids: &[u32],
        actor: &str,
    ) -> Result<usize> {
        if bug_ids.is_empty() {
            return Ok(0);
        }
        let actor_clean = actor.trim().trim_start_matches('@');
        let actor_display = if actor_clean.is_empty() {
            "user".to_string()
        } else {
            actor_clean.to_string()
        };
        let cfg = self.workspace_flow_config(workspace_id);
        let dir = self.bug_doc_dir(workspace_id, &cfg);

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let now = now_unix_ts();

        let ids: Vec<u32> = overlay
            .bugs
            .iter()
            .filter(|b| {
                bug_ids.contains(&b.id)
                    && b.closed_at.is_none()
                    && b.revision_pending
                    && b.triage.as_ref().is_some_and(|t| {
                        t.confirmed
                            && (t.kind == BugKind::Design
                                || (t.kind == BugKind::Requirement
                                    && matches!(
                                        b.req_change_status,
                                        Some(
                                            BugReqChangeStatus::LocalAmending
                                                | BugReqChangeStatus::ProposalSynced
                                        )
                                    )))
                    })
            })
            .map(|b| b.id)
            .collect();
        if ids.is_empty() {
            return Ok(0);
        }
        if let Some(d) = dir.as_deref() {
            for id in &ids {
                Self::append_bug_doc_line(
                    d,
                    *id,
                    now,
                    "revision_dispatched",
                    &actor_display,
                    "已派发方案修订",
                )?;
            }
        }
        for b in overlay.bugs.iter_mut().filter(|b| ids.contains(&b.id)) {
            b.revision_dispatched_at = Some(now);
            b.history.push(BugEvent {
                at: now,
                action: "revision_dispatched".to_string(),
                actor: actor_display.clone(),
                note: "已派发方案修订".to_string(),
            });
        }
        overlay.design_critic_verdict = None;
        overlay.design_critic_reviewed_version = None;
        overlay.design_critic_reviewed_design_rev = None;
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(ids.len())
    }

    /// 需求已吸收 · 无需修复任务：直接关闭需求类 Bug 并写入 `bugs/BUG-N.md`
    pub fn flow_close_bug_absorbed(
        &self,
        workspace_id: Uuid,
        bug_id: u32,
        reason: &str,
        actor: &str,
    ) -> Result<BugRecord> {
        let clean_reason = reason.trim();
        if clean_reason.is_empty() {
            bail!("需求已吸收关闭原因不能为空");
        }
        let actor_clean = actor.trim().trim_start_matches('@');
        let actor_display = if actor_clean.is_empty() {
            "user".to_string()
        } else {
            actor_clean.to_string()
        };
        let cfg = self.workspace_flow_config(workspace_id);
        let dir = self.bug_doc_dir(workspace_id, &cfg);

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let bug = overlay
            .bugs
            .iter_mut()
            .find(|b| b.id == bug_id)
            .with_context(|| format!("未找到 BUG-{bug_id}"))?;
        if bug.closed_at.is_some() {
            bail!("BUG-{bug_id} 已关闭");
        }
        if !bug
            .triage
            .as_ref()
            .is_some_and(|t| t.confirmed && t.kind == BugKind::Requirement)
        {
            bail!("BUG-{bug_id} 尚未确认归因为需求类缺陷（requirement）");
        }
        let now = now_unix_ts();
        let note = format!("需求已吸收 · 无需修复任务：{clean_reason}");
        if let Some(d) = dir.as_deref() {
            Self::append_bug_doc_line(d, bug_id, now, "closed_absorbed", &actor_display, &note)?;
        }
        bug.closed_at = Some(now);
        bug.close_reason = Some(clean_reason.to_string());
        bug.revision_pending = false;
        bug.history.push(BugEvent {
            at: now,
            action: "closed_absorbed".to_string(),
            actor: actor_display,
            note,
        });
        let cloned = bug.clone();
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(cloned)
    }

    fn flow_sync_bug_proposal(
        &self,
        workspace_id: Uuid,
        bug_id: u32,
        actor: &str,
    ) -> Result<BugRecord> {
        let actor_clean = actor.trim().trim_start_matches('@');
        let actor_display = if actor_clean.is_empty() {
            "agent".to_string()
        } else {
            actor_clean.to_string()
        };
        let cfg = self.workspace_flow_config(workspace_id);
        let dir = self.bug_doc_dir(workspace_id, &cfg);

        let mut map = self
            .workspaces
            .lock()
            .map_err(|e| anyhow::anyhow!("Hub 锁异常: {e}"))?;
        let ws = map.entry(workspace_id).or_default();
        let cfg = Self::ensure_flow_config_locked(&self.arbiter_home, workspace_id, ws);
        let amendments_len = cfg.amendments.len() as u32;
        let skey = active_overlay_key(&cfg);
        let overlay = Self::ensure_overlay_locked(&self.arbiter_home, workspace_id, ws, &skey);
        let proposal_ver = overlay.proposal_version;
        let bug = overlay
            .bugs
            .iter_mut()
            .find(|b| b.id == bug_id)
            .with_context(|| format!("未找到 BUG-{bug_id}"))?;
        if bug.closed_at.is_some() {
            bail!("BUG-{bug_id} 已关闭");
        }
        if !bug
            .triage
            .as_ref()
            .is_some_and(|t| t.confirmed && t.kind == BugKind::Requirement)
        {
            bail!("BUG-{bug_id} 尚未确认归因为需求类缺陷（requirement）");
        }
        let now = now_unix_ts();
        let note = format!("已关联同步提案 v{proposal_ver} (amendment rev {amendments_len})");
        if let Some(d) = dir.as_deref() {
            Self::append_bug_doc_line(d, bug_id, now, "proposal_synced", &actor_display, &note)?;
        }
        bug.req_change_status = Some(BugReqChangeStatus::ProposalSynced);
        bug.linked_proposal_version = Some(proposal_ver);
        bug.linked_amendment_rev = Some(amendments_len);
        bug.revision_pending = true;
        bug.history.push(BugEvent {
            at: now,
            action: "proposal_synced".to_string(),
            actor: actor_display,
            note,
        });
        let cloned = bug.clone();
        let snap = overlay.clone();
        Self::save_overlay_disk(&self.arbiter_home, workspace_id, &skey, &snap);
        self.mark_workspace_spec_dirty_locked(workspace_id, ws);
        drop(map);
        self.notify_ui();
        Ok(cloned)
    }

    fn handle_spec_bug_link_proposal(
        &self,
        workspace_id: Uuid,
        from_agent: &str,
        id: u32,
        external_note: Option<&str>,
        sync: bool,
        absorbed_reason: Option<&str>,
    ) -> IpcResponse {
        let ext_note = external_note.map(str::trim).filter(|s| !s.is_empty());
        let abs_reason = absorbed_reason.map(str::trim).filter(|s| !s.is_empty());
        if external_note.is_some() && ext_note.is_none() {
            return IpcResponse::err("external_note 不能为空");
        }
        if absorbed_reason.is_some() && abs_reason.is_none() {
            return IpcResponse::err("absorbed_reason 不能为空");
        }
        let mode_count =
            usize::from(ext_note.is_some()) + usize::from(sync) + usize::from(abs_reason.is_some());
        if mode_count != 1 {
            return IpcResponse::err(
                "external_note、sync、absorbed_reason 三种操作模式必须恰好指定其一",
            );
        }

        let actor = if from_agent.trim().is_empty() {
            "agent".to_string()
        } else {
            from_agent.trim().trim_start_matches('@').to_string()
        };

        let (res, msg_prefix) = if let Some(note) = ext_note {
            (
                self.flow_mark_bug_req_path(
                    workspace_id,
                    id,
                    BugReqChangeSource::ExternalPmUpdate,
                    BugReqChangeStatus::ExternalPending,
                    Some(note),
                ),
                format!("已将 BUG-{id} 标记为等待外部需求更新"),
            )
        } else if sync {
            (
                self.flow_sync_bug_proposal(workspace_id, id, &actor),
                format!("已将 BUG-{id} 关联同步至当前需求提案"),
            )
        } else if let Some(reason) = abs_reason {
            (
                self.flow_close_bug_absorbed(workspace_id, id, reason, &actor),
                format!("已关闭 BUG-{id}（需求已吸收）"),
            )
        } else {
            return IpcResponse::err("未指定有效的操作模式");
        };

        match res {
            Ok(bug) => {
                let (_, tasks) = self.flow_bugs(workspace_id);
                let data = serde_json::json!({
                    "id": bug.id,
                    "stage": bug_stage(&bug, &tasks),
                    "req_change_source": bug.req_change_source,
                    "req_change_status": bug.req_change_status,
                    "linked_proposal_version": bug.linked_proposal_version,
                });
                IpcResponse::ok_data(msg_prefix, data)
            }
            Err(e) => IpcResponse::err(format!("{e:#}")),
        }
    }
}

fn mark_passed_command_checks_stale(overlay: &mut FlowRuntimeOverlay) {
    for ck in &mut overlay.checks {
        if ck.kind == FlowCheckKind::Command && ck.status == FlowCheckStatus::Passed {
            ck.status = FlowCheckStatus::Stale;
        }
    }
}

fn active_overlay_key(cfg: &WorkspaceFlowConfig) -> String {
    if cfg.mode == FlowMode::Scratch {
        "_scratch".to_string()
    } else {
        overlay_storage_key(cfg.active_change.as_deref())
    }
}

fn active_tasks_path(cfg: &WorkspaceFlowConfig) -> Option<PathBuf> {
    if cfg.mode == FlowMode::Scratch {
        return None;
    }
    let root = cfg.spec_root.as_ref()?;
    let chg = cfg
        .active_change
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(
        root.join("openspec")
            .join("changes")
            .join(chg)
            .join("tasks.md"),
    )
}

fn select_task_file_and_key<'a>(
    paths: &'a [(String, PathBuf)],
    key: &'a str,
) -> (Option<&'a PathBuf>, &'a str, Option<String>) {
    // 与 parse_all_workspace_tasks 一致，只有多清单才加仓库前缀。
    if let [(_, path)] = paths {
        return (Some(path), key, None);
    }
    if paths.len() > 1
        && let Some((prefix, sub_key)) = key.split_once(':')
        && let Some((rname, tp)) = paths.iter().find(|(r, _)| r == prefix)
    {
        return (Some(tp), sub_key, Some(rname.clone()));
    }
    (None, key, None)
}

fn update_workspace_task_done_state(
    paths: &[(String, PathBuf)],
    key: &str,
    title: &str,
    done: bool,
) {
    if paths.is_empty() {
        return;
    }
    let (target_opt, sub_key, _) = select_task_file_and_key(paths, key);
    if let Some(tp) = target_opt
        && tp.is_file()
    {
        let _ = set_openspec_task_done_by_key(tp, sub_key, title, done);
        return;
    }
    for (_, tp) in paths {
        if tp.is_file() && set_openspec_task_done_by_key(tp, sub_key, title, done).is_ok() {
            break;
        }
    }
}

impl SwarmHub {
    fn prelock_business_repos(&self, workspace_id: Uuid) -> Vec<(String, PathBuf)> {
        let spec_opt = (|| {
            let store_guard = self.store.lock().ok()?;
            let store_arc = store_guard.as_ref().cloned()?;
            drop(store_guard);
            let store = store_arc.lock().ok()?;
            store.get_workspace(workspace_id)?.worktree_spec().cloned()
        })();
        let Some(spec) = spec_opt else {
            return Vec::new();
        };
        spec.mounted_repos
            .iter()
            .filter(|r| !r.is_spec_hub)
            .map(|r| (r.repo_name.clone(), r.worktree_path.clone()))
            .collect()
    }

    fn workspace_business_repos(
        &self,
        workspace_id: Uuid,
        cfg: &WorkspaceFlowConfig,
    ) -> (Vec<(String, PathBuf)>, Option<String>) {
        let spec_opt = (|| {
            let store_guard = self.store.lock().ok()?;
            let store_arc = store_guard.as_ref().cloned()?;
            drop(store_guard);
            let store = store_arc.lock().ok()?;
            store.get_workspace(workspace_id)?.worktree_spec().cloned()
        })();
        let Some(spec) = spec_opt else {
            return (Vec::new(), cfg.change_id.clone());
        };
        let chg_id = spec.change_id.clone().or_else(|| cfg.change_id.clone());
        let repos = spec
            .mounted_repos
            .iter()
            .filter(|r| !r.is_spec_hub)
            .map(|r| (r.repo_name.clone(), r.worktree_path.clone()))
            .collect();
        (repos, chg_id)
    }

    fn resolve_workspace_tasks_paths(
        &self,
        workspace_id: Uuid,
        cfg: &WorkspaceFlowConfig,
    ) -> Vec<(String, PathBuf)> {
        let (repos, change_id) = self.workspace_business_repos(workspace_id, cfg);
        Self::resolve_tasks_paths_from_repos(cfg, &repos, change_id.as_deref(), false).unwrap_or_default()
    }

    fn resolve_tasks_paths_from_repos(
        cfg: &WorkspaceFlowConfig,
        repos: &[(String, PathBuf)],
        change_id: Option<&str>,
        strict: bool,
    ) -> Result<Vec<(String, PathBuf)>> {
        if cfg.mode == FlowMode::Scratch {
            return Ok(Vec::new());
        }
        let Some(chg) = cfg
            .active_change
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for (rname, rpath) in repos {
            let dir = if strict {
                arbiter_plugin::openspec::find_review_subrepo_change_dir(rpath, chg, change_id)?
            } else {
                find_subrepo_change_dir(rpath, chg, change_id)
            };
            if let Some(sub_dir) = dir {
                let tp = sub_dir.join("tasks.md");
                if tp.is_file() {
                    out.push((rname.clone(), tp));
                }
            }
        }
        if out.is_empty()
            && let Some(tp) = active_tasks_path(cfg)
            && tp.is_file()
        {
            out.push(("spec_root".to_string(), tp));
        }
        Ok(out)
    }

    fn parse_all_workspace_tasks(
        &self,
        workspace_id: Uuid,
        cfg: &WorkspaceFlowConfig,
    ) -> Option<Vec<OpenSpecTaskItem>> {
        let paths = self.resolve_workspace_tasks_paths(workspace_id, cfg);
        if paths.is_empty() {
            return None;
        }
        if paths.len() == 1 {
            return Some(parse_tasks_markdown(&paths[0].1));
        }
        let mut agg = Vec::new();
        for (rname, tp) in &paths {
            for mut item in parse_tasks_markdown(tp) {
                item.task_key = format!("{rname}:{}", item.task_key);
                item.group = if item.group.is_empty() {
                    format!("[{rname}]")
                } else {
                    format!("[{rname}] {}", item.group)
                };
                agg.push(item);
            }
        }
        Some(agg)
    }
}

fn collect_ws_git_dirs(ws: &WorkspaceSwarmState) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for t in &ws.terminals {
        if !dirs.contains(&t.cwd) {
            dirs.push(t.cwd.clone());
        }
    }
    dirs
}

fn collect_base_heads_locked(
    biz_repos: &[(String, PathBuf)],
    ws: &WorkspaceSwarmState,
) -> HashMap<String, String> {
    let mut base_heads = HashMap::new();
    for (repo_name, repo_path) in biz_repos {
        if let Some(sha) = git_head_commit_sha(repo_path) {
            base_heads.insert(repo_name.clone(), sha);
        }
    }
    if base_heads.is_empty() {
        for d in collect_ws_git_dirs(ws) {
            if let Some(sha) = git_head_commit_sha(&d) {
                let name = d
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("workspace")
                    .to_string();
                base_heads.insert(name, sha);
            }
        }
    }
    base_heads
}

fn merge_handoff_git_dirs(
    biz_repos: &[(String, PathBuf)],
    ws: &WorkspaceSwarmState,
) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for (name, path) in biz_repos {
        if !out.iter().any(|(_, p)| paths_equal(p, path)) {
            out.push((name.clone(), path.clone()));
        }
    }
    for d in collect_ws_git_dirs(ws) {
        if !out.iter().any(|(_, p)| paths_equal(p, &d)) {
            let name = d
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("workspace")
                .to_string();
            out.push((name, d));
        }
    }
    out
}

fn sanitize_key(k: &str) -> String {
    k.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

fn strip_repo_query_prefix(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches(['/', '\\']);
    let without_dot = trimmed
        .strip_prefix("./")
        .or_else(|| trimmed.strip_prefix(".\\"))
        .unwrap_or(trimmed);
    without_dot.replace('\\', "/")
}

fn paths_equal(a: &Path, b: &Path) -> bool {
    let ca = fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let cb = fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    ca == cb
}

#[allow(clippy::too_many_arguments)]
fn git_head_commit_sha(dir: &Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!sha.is_empty()).then_some(sha)
}

#[allow(clippy::too_many_arguments)]
fn write_handoff_packet(
    arbiter_home: &PathBuf,
    ws_id: Uuid,
    filename: &str,
    title: &str,
    cfg: &WorkspaceFlowConfig,
    task: &FlowTask,
    git_dirs: &[(String, PathBuf)],
    extra_section: &str,
) -> Option<PathBuf> {
    let dir = arbiter_home
        .join("workspaces")
        .join(ws_id.to_string())
        .join("handoffs");
    fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("{filename}.md"));

    let mut md = format!("# {title}\n\n");
    md.push_str(&format!(
        "- 任务键: `{}` (Rev {})\n- 分组: {}\n- 状态: {}\n",
        task.key,
        cfg.revision.max(1),
        task.group,
        task.status.label()
    ));
    if let (Some(r), Some(c)) = (&cfg.spec_root, &cfg.active_change) {
        md.push_str(&format!(
            "- 规范目录: `{}`\n",
            r.join("openspec").join("changes").join(c).display()
        ));
    }
    if let Some(cid) = &cfg.change_id {
        md.push_str(&format!("- 需求单号: `{cid}`\n"));
    }
    if !extra_section.trim().is_empty() {
        md.push_str("\n## 交接上下文\n\n");
        md.push_str(extra_section.trim());
        md.push('\n');
    }

    let open_findings: Vec<&ReviewFinding> = task.findings.iter().filter(|f| !f.resolved).collect();
    if !open_findings.is_empty() {
        md.push_str("\n## 未解决 Review Findings\n\n");
        for f in open_findings {
            let prefix = if f.repo.is_empty() {
                f.file.clone()
            } else {
                format!("{}:{}", f.repo, f.file)
            };
            md.push_str(&format!(
                "- [{}] `{}:{}` — {}\n",
                f.severity, prefix, f.line, f.comment
            ));
        }
    }

    if !cfg.decisions.is_empty() {
        md.push_str("\n## 近期共享决策\n\n");
        for d in cfg.decisions.iter().rev().take(5).rev() {
            md.push_str(&format!("- (@{}) {}\n", d.actor, d.content));
        }
    }

    // 区块 A：显式声明的本任务已确认改动范围
    let has_block_a = !task.submitted_files.is_empty() || !task.submitted_commits.is_empty();
    if has_block_a {
        md.push_str("\n## 本任务已确认改动范围\n\n");
        md.push_str("以下为提交方显式声明的已确认本任务审查边界：\n\n");
        if !task.submitted_files.is_empty() {
            md.push_str("### 已声明文件\n");
            for f in &task.submitted_files {
                md.push_str(&format!("- `{f}`\n"));
            }
            md.push('\n');
        }
        if !task.submitted_commits.is_empty() {
            md.push_str("### 已声明提交 / 范围\n");
            for c in &task.submitted_commits {
                md.push_str(&format!("- `{c}`\n"));
                let is_range = c.contains("..");
                for (repo_label, d) in git_dirs.iter().take(16) {
                    let args: Vec<&str> = if is_range {
                        vec!["diff", "--stat", c.as_str()]
                    } else {
                        vec!["show", "--stat", "--oneline", c.as_str()]
                    };
                    if let Ok(out) = std::process::Command::new("git")
                        .arg("-C")
                        .arg(d)
                        .args(&args)
                        .output()
                        && out.status.success()
                    {
                        let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
                        if !txt.is_empty() {
                            md.push_str(&format!(
                                "#### {repo_label} (`{c}`)\n```\n{txt}\n```\n",
                            ));
                        }
                    }
                }
            }
        }
    }

    // 区块 B：工作区当前改动快照（仅候选参考，非完整或独占任务边界）
    let mut snapshot_buf = String::new();
    for (repo_label, d) in git_dirs.iter().take(16) {
        let mut repo_buf = String::new();
        if let Ok(out) = std::process::Command::new("git")
            .arg("-C")
            .arg(d)
            .args(["diff", "--stat"])
            .output()
            && out.status.success()
        {
            let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !txt.is_empty() {
                repo_buf.push_str(&format!("未暂存 (`git diff --stat`):\n```\n{txt}\n```\n"));
            }
        }
        if let Ok(out) = std::process::Command::new("git")
            .arg("-C")
            .arg(d)
            .args(["diff", "--cached", "--stat"])
            .output()
            && out.status.success()
        {
            let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !txt.is_empty() {
                repo_buf.push_str(&format!("已暂存 (`git diff --cached --stat`):\n```\n{txt}\n```\n"));
            }
        }
        if let Ok(out) = std::process::Command::new("git")
            .arg("-C")
            .arg(d)
            .args(["ls-files", "--others", "--exclude-standard"])
            .output()
            && out.status.success()
        {
            let lines: Vec<&str> = std::str::from_utf8(&out.stdout)
                .unwrap_or("")
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(50)
                .collect();
            if !lines.is_empty() {
                repo_buf.push_str(&format!(
                    "未跟踪新文件:\n```\n{}\n```\n",
                    lines.join("\n")
                ));
            }
        }
        let dir_name = d.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if let Some(base_sha) = task
            .base_head_commits
            .get(repo_label.as_str())
            .or_else(|| task.base_head_commits.get(dir_name))
            && git_head_commit_sha(d).as_deref() != Some(base_sha.as_str())
        {
            let range = format!("{base_sha}..HEAD");
            if let Ok(out) = std::process::Command::new("git")
                .arg("-C")
                .arg(d)
                .args(["log", "--oneline", &range])
                .output()
                && out.status.success()
            {
                let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !txt.is_empty() {
                    repo_buf.push_str(&format!(
                        "认领后新增提交 (`{range}`):\n```\n{txt}\n```\n"
                    ));
                }
            }
            if let Ok(out) = std::process::Command::new("git")
                .arg("-C")
                .arg(d)
                .args(["diff", "--stat", &range])
                .output()
                && out.status.success()
            {
                let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !txt.is_empty() {
                    repo_buf.push_str(&format!(
                        "认领后提交统计 (`git diff --stat {range}`):\n```\n{txt}\n```\n"
                    ));
                }
            }
        }
        if !repo_buf.is_empty() {
            snapshot_buf.push_str(&format!("### {repo_label} ({})\n{repo_buf}", d.display()));
        }
    }
    if !snapshot_buf.is_empty() {
        md.push_str("\n## 工作区当前改动快照（候选参考，非完整或独占任务边界）\n\n");
        md.push_str("> 注意：在共享工作区并行协同或含用户既有改动时，该快照仅作为候选参考，并非本任务完整或独占边界。\n");
        if !has_block_a {
            md.push_str("> 当前提交未附带区块 A 显式边界声明，请审查员结合任务职责甄别归属；对无法确认为本任务引入的共享工作区改动严禁发起 `reject`。\n");
        }
        md.push('\n');
        md.push_str(&snapshot_buf);
    }

    fs::write(&path, md).ok()?;
    Some(path)
}

fn write_decisions_disk(arbiter_home: &PathBuf, ws_id: Uuid, decisions: &[DecisionEntry]) {
    let dir = arbiter_home.join("workspaces").join(ws_id.to_string());
    let _ = fs::create_dir_all(&dir);
    let mut md = String::from("# 需求共享决策与契约变更\n\n");
    for d in decisions {
        md.push_str(&format!("- (@{}) {}\n", d.actor, d.content));
    }
    let _ = fs::write(dir.join("decisions.md"), md);
}

fn extract_ws_prompt_extras(
    ws: &arbiter_workspace::Workspace,
    proj: &arbiter_workspace::RootProject,
    flow_cfg: &WorkspaceFlowConfig,
) -> (Option<String>, Option<String>, Option<String>, Vec<String>) {
    let wt_spec = ws.worktree_spec();
    let change_id = wt_spec
        .and_then(|s| s.change_id.clone())
        .or_else(|| flow_cfg.change_id.clone());
    let primary_repo = wt_spec.and_then(|s| {
        if s.business_repos().len() >= 2 {
            s.resolved_primary_repo()
        } else {
            None
        }
    });
    let mounted_repos = wt_spec.map(|s| s.mounted_repos.as_slice()).unwrap_or(&[]);
    let spec_hub_path = mounted_repos
        .iter()
        .find(|r| r.is_spec_hub)
        .map(|r| r.worktree_path.display().to_string())
        .or_else(|| {
            proj.spec_hub
                .as_ref()
                .map(|h| h.path.display().to_string())
        });
    let mounted_repos_summary = mounted_repos
        .iter()
        .map(|r| {
            if r.is_spec_hub {
                format!("{} (branch: {}) [SpecHub]", r.repo_name, r.branch)
            } else if primary_repo.as_deref() == Some(r.repo_name.as_str()) {
                format!("{} (branch: {}) [主仓]", r.repo_name, r.branch)
            } else {
                format!("{} (branch: {})", r.repo_name, r.branch)
            }
        })
        .collect();
    (change_id, spec_hub_path, primary_repo, mounted_repos_summary)
}

fn describe_terminal_spec_role(
    phase_tag: Option<&str>,
    bindings: &crate::flow::RoleBindings,
    agent_name: &str,
) -> Option<String> {
    if let Some(tag) = phase_tag.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(slot) = StageSlot::from_tag(tag) {
            return Some(format!("{} ({})", slot.label(), slot.as_tag()));
        }
        return Some(tag.to_string());
    }
    describe_agent_spec_roles(bindings, agent_name)
}

fn provider_model_segment(term: &ManagedTerminal) -> String {
    let prov = if term.provider_name.trim().is_empty() {
        term.provider_id.trim()
    } else {
        term.provider_name.trim()
    };
    let model = term.model.as_deref().map(str::trim).filter(|m| !m.is_empty());
    match (prov.is_empty(), model) {
        (false, Some(m)) => format!("{prov}/{m}"),
        (false, None) => prov.to_string(),
        (true, Some(m)) => m.to_string(),
        (true, None) => String::new(),
    }
}

fn format_terminal_identity(term: &ManagedTerminal) -> String {
    let title = term.display_title();
    let title_trimmed = title.trim();
    let has_distinct_title = !title_trimmed.is_empty() && title_trimmed != term.agent_name;
    let prov_model = provider_model_segment(term);
    match (has_distinct_title, prov_model.is_empty()) {
        (true, false) => format!("{title_trimmed} (@{} · {prov_model})", term.agent_name),
        (true, true) => format!("{title_trimmed} (@{})", term.agent_name),
        (false, false) => format!("@{} · {prov_model}", term.agent_name),
        (false, true) => format!("@{}", term.agent_name),
    }
}

fn format_sender_header(terminals: &[Arc<ManagedTerminal>], from: &str) -> String {
    let clean = from.trim().trim_start_matches('@');
    if clean.is_empty() || is_human_actor(clean) {
        return "[来自 用户]:".to_string();
    }
    if clean == "system" {
        return "[来自 系统]:".to_string();
    }
    if let Some(term) = terminals.iter().find(|t| t.agent_name == clean) {
        format!("[来自 {}]:", format_terminal_identity(term))
    } else {
        format!("[来自 @{clean}]:")
    }
}

fn format_injected_message(from: &str, from_header: &str, content: &str) -> String {
    if is_human_actor(from) {
        content.to_string()
    } else if from_header.trim().is_empty() {
        let clean = from.trim().trim_start_matches('@');
        format!("[来自 @{clean}]:\n{content}")
    } else {
        format!("{from_header}\n{content}")
    }
}

fn format_actor_label(terminals: &[Arc<ManagedTerminal>], actor: &str) -> Option<String> {
    let clean = actor.trim().trim_start_matches('@');
    if clean.is_empty() {
        return None;
    }
    if is_human_actor(clean) {
        return Some("用户".to_string());
    }
    if clean == "system" {
        return Some("系统".to_string());
    }
    if clean == "all" {
        return Some("全部成员".to_string());
    }
    if let Some(term) = terminals.iter().find(|t| t.agent_name == clean) {
        let title = term.display_title();
        let title_trimmed = title.trim();
        if !title_trimmed.is_empty() && title_trimmed != clean {
            return Some(format!("{title_trimmed} (@{clean})"));
        }
    }
    Some(format!("@{clean}"))
}

fn describe_agent_spec_roles(
    bindings: &crate::flow::RoleBindings,
    agent_name: &str,
) -> Option<String> {
    let mut roles = Vec::new();
    if bindings.planner.as_deref() == Some(agent_name) {
        roles.push("规划");
    }
    if bindings.implementers.iter().any(|a| a == agent_name) {
        roles.push("实现");
    }
    if bindings.reviewer.as_deref() == Some(agent_name) {
        roles.push("审查");
    }
    if roles.is_empty() {
        None
    } else {
        Some(roles.join(" / "))
    }
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn build_first_message_hint(
    agent_name: &str,
    role: AgentRole,
    ws_ctx: &WorkspacePromptContext,
) -> String {
    let mut hint = format!(
        "[Arbiter 协同身份: @{} | 角色: {} | 项目: {} | 工作区: {}]\n{}\n常用命令: `arbiter-ctl spec status` 查看变更与任务；`arbiter-ctl spec submit <key> \"摘要\"` 提交审查；`arbiter-ctl send @队友 \"消息\"` 直接联络。",
        agent_name,
        role.label(),
        ws_ctx.project_name,
        ws_ctx.workspace_name,
        role.duty_prompt()
    );
    hint.push_str(
        "\n\n[Git 提交规范]\n\
         - 执行 `git commit` 时请使用「英文 Conventional 类型前缀 + 中文范围与中文描述」格式（例如 `feat(模块): 新增功能说明`、`fix(模块): 修复问题说明`、`chore(配置): 调整配置`）。",
    );
    if let Some(tpl) = ws_ctx
        .commit_template
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        hint.push_str(&format!("\n- 当前项目已配置提交模板，请优先遵循：`{tpl}`"));
    }
    if let Some(rendered) =
        render_workspace_custom_prompt(&ws_ctx.custom_prompt, agent_name, ws_ctx)
    {
        hint.push_str("\n\n[工作区固定提示词]\n");
        hint.push_str(&rendered);
    }
    hint
}

fn summarize(s: &str) -> String {
    let one_line = s.lines().next().unwrap_or("").trim();
    if one_line.chars().count() <= 80 {
        one_line.to_string()
    } else {
        let mut t: String = one_line.chars().take(80).collect();
        t.push_str("...");
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arbiter_plugin::compute_legacy_design_docs_sha256;

    fn mk_flow_task(key: &str, title: &str) -> FlowTask {
        FlowTask {
            key: key.to_string(),
            group: "1. Core".to_string(),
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
        }
    }

    #[test]
    fn ensure_overlay_locked_cleans_legacy_stage_tasks_and_persists() {
        let base = std::env::temp_dir().join(format!("arbiter-hub-clean-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let ws_id = Uuid::new_v4();
        let skey = overlay_storage_key(Some("demo-change"));
        let flow_dir = base.join("workspaces").join(ws_id.to_string()).join("flows");
        fs::create_dir_all(&flow_dir).unwrap();
        let overlay_path = flow_dir.join(format!("{skey}.json"));

        let legacy = FlowRuntimeOverlay {
            next_scratch_id: 1,
            tasks: vec![
                mk_flow_task("STAGE-proposal", "生成提案"),
                mk_flow_task("STAGE-critic", "方案挑刺"),
                mk_flow_task("1.1", "真实实施任务"),
            ],
            checks: Vec::new(),
            next_check_id: 1,
            ..Default::default()
        };
        fs::write(&overlay_path, serde_json::to_string_pretty(&legacy).unwrap()).unwrap();

        let mut ws_state = WorkspaceSwarmState::default();
        let loaded = SwarmHub::ensure_overlay_locked(&base, ws_id, &mut ws_state, &skey);
        assert_eq!(loaded.tasks.len(), 1);
        assert_eq!(loaded.tasks[0].key, "1.1");

        // 验证已同步写回磁盘自愈
        let disk_raw = fs::read_to_string(&overlay_path).unwrap();
        let disk_parsed: FlowRuntimeOverlay = serde_json::from_str(&disk_raw).unwrap();
        assert_eq!(disk_parsed.tasks.len(), 1);
        assert_eq!(disk_parsed.tasks[0].key, "1.1");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn promote_scratch_preserves_checks_and_filters_stage_tasks() {
        let base = std::env::temp_dir().join(format!("arbiter-hub-promote-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let spec_root = base.join("repo");
        fs::create_dir_all(spec_root.join("openspec/changes")).unwrap();
        let hub = SwarmHub::new(base.join("home"), base.join("bin"));
        let ws_id = Uuid::new_v4();

        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.entry(ws_id).or_default();
            ws.flow_overlays.insert(
                "_scratch".to_string(),
                FlowRuntimeOverlay {
                    next_scratch_id: 3,
                    tasks: vec![
                        mk_flow_task("STAGE-proposal", "虚拟阶段任务"),
                        mk_flow_task("T-1", "真实草稿任务"),
                    ],
                    checks: vec![FlowCheckItem {
                        id: "C-1".to_string(),
                        name: "cargo test".to_string(),
                        kind: FlowCheckKind::Command,
                        repo_name: None,
                        command: "cargo test".to_string(),
                        required: true,
                        status: FlowCheckStatus::Passed,
                        exit_code: Some(0),
                        output_tail: "ok".to_string(),
                        updated_at: 10,
                    }],
                    next_check_id: 2,
                    ..Default::default()
                },
            );
        }

        let created = hub
            .flow_promote_scratch_to_change(ws_id, &spec_root, "promoted-feat", true)
            .unwrap();
        assert_eq!(created, "promoted-feat");

        let checks = hub.flow_checks(ws_id);
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].id, "C-1");
        assert_eq!(checks[0].status, FlowCheckStatus::Passed);

        let new_skey = overlay_storage_key(Some(&created));
        let map = hub.workspaces.lock().unwrap();
        let ws = map.get(&ws_id).unwrap();
        let promoted_overlay = ws.flow_overlays.get(&new_skey).unwrap();
        assert_eq!(promoted_overlay.next_check_id, 2);
        assert_eq!(promoted_overlay.tasks.len(), 1);
        assert!(!promoted_overlay.tasks.iter().any(|t| t.key.starts_with("STAGE-")));
        assert_eq!(promoted_overlay.tasks[0].title, "真实草稿任务");

        let scratch_overlay = ws.flow_overlays.get("_scratch").unwrap();
        assert!(scratch_overlay.tasks.is_empty());
        assert!(scratch_overlay.checks.is_empty());
        assert_eq!(scratch_overlay.next_check_id, 1);
        drop(map);

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    fn spawn_dummy_terminal(
        ws_id: Uuid,
        cwd: &PathBuf,
        agent_name: &str,
        role: &str,
        provider_id: &str,
    ) -> Arc<ManagedTerminal> {
        spawn_dummy_terminal_with_stage(
            ws_id,
            cwd,
            agent_name,
            role,
            provider_id,
            provider_id,
            None,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_dummy_terminal_with_stage(
        ws_id: Uuid,
        cwd: &PathBuf,
        agent_name: &str,
        role: &str,
        provider_id: &str,
        provider_name: &str,
        model: Option<&str>,
        phase_tag: Option<&str>,
        session_title: Option<&str>,
    ) -> Arc<ManagedTerminal> {
        let term = ManagedTerminal::spawn(
            TerminalSpawnConfig {
                workspace_id: ws_id,
                terminal_instance_id: None,
                agent_name: agent_name.to_string(),
                role: role.to_string(),
                provider_id: provider_id.to_string(),
                provider_name: provider_name.to_string(),
                model: model.map(str::to_string),
                effort: None,
                phase_tag: phase_tag.map(str::to_string),
                phase_tag_migrated: false,
                session_id: None,
                session_title: session_title.map(str::to_string),
                custom_title: None,
                auto_titled: false,
                // 测试终端要持续消费长审查包，否则 PTY 缓冲区写满后会阻塞投递。
                bin: "sh".to_string(),
                args: vec!["-c".into(), "stty -echo -icanon && exec cat >/dev/null".into()],
                cwd: cwd.clone(),
                env: HashMap::from([("ARBITER_HOME".into(), cwd.to_string_lossy().into_owned())]),
                approval_patterns: Vec::new(),
                ready_patterns: Vec::new(),
                shell_integration: false,
                palette: None,
                use_first_message_hint: false,
                first_message_hint: String::new(),
                initial_first_message_sent: true,
                has_stop_hook: false,
                cols: 80,
                rows: 24,
                created_at_unix: 0,
            },
            None,
        )
        .unwrap();
        // 17.2 后无令牌终端审查投递 Fail-Closed，模拟新拉起终端
        term.set_caller_token_hash(Some("test-token-hash".to_string()));
        term
    }

    #[test]
    fn flow_approve_blocks_auto_dispatch_when_stale_or_drifted() {
        let base = std::env::temp_dir().join(format!("arbiter-hub-approve-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let hub = SwarmHub::new(base.join("home"), base.join("bin"));
        let ws_id = Uuid::new_v4();

        let mut t1 = mk_flow_task("1.1", "待审批任务");
        t1.status = SwarmTaskStatus::Review;
        t1.assignee = Some("coder-1".to_string());
        let mut t2 = mk_flow_task("1.2", "后续待办任务");
        t2.status = SwarmTaskStatus::Todo;
        let mut t3 = mk_flow_task("1.3", "另一在进行任务");
        t3.status = SwarmTaskStatus::Doing;
        t3.stale = true;

        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.entry(ws_id).or_default();
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "coder-1",
                "coder",
                "codex",
                "Codex",
                None,
                Some("implement"),
                None,
            ));
            ws.flow_config = Some(WorkspaceFlowConfig {
                mode: FlowMode::Scratch,
                advance_mode: AdvanceMode::Auto,
                ..Default::default()
            });
            ws.flow_overlays.insert(
                "_scratch".to_string(),
                FlowRuntimeOverlay {
                    next_scratch_id: 4,
                    tasks: vec![t1, t2, t3],
                    checks: Vec::new(),
                    next_check_id: 1,
                    proposal_version: 2,
                    design_synced_version: 2,
                    proposal_baseline: None,
                    ..Default::default()
                },
            );
        }

        // 存在 stale 任务时即使处于 Auto 模式也禁止自动续派
        let (_, auto1) = hub.flow_approve_task(ws_id, "1.1", "user", None).unwrap();
        assert!(auto1.is_none());

        // 清除 stale 后若发生 proposal_version > design_synced_version 漂移仍禁止自动续派
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            let ov = ws.flow_overlays.get_mut("_scratch").unwrap();
            ov.tasks[2].stale = false;
            ov.tasks[0].status = SwarmTaskStatus::Review;
            ov.proposal_version = 3;
            ov.design_synced_version = 2;
        }
        let (_, auto2) = hub.flow_approve_task(ws_id, "1.1", "user", None).unwrap();
        assert!(auto2.is_none());

        // 版本号一致但 proposal_content_drifted == true 时仍禁止自动续派
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            let ov = ws.flow_overlays.get_mut("_scratch").unwrap();
            ov.tasks[0].status = SwarmTaskStatus::Review;
            ov.proposal_version = 3;
            ov.design_synced_version = 3;
            ov.proposal_content_drifted = true;
        }
        let (_, auto3) = hub.flow_approve_task(ws_id, "1.1", "user", None).unwrap();
        assert!(auto3.is_none());

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn flow_amend_requirement_ex_only_proposal_marks_stale_without_broadcast() {
        let base = std::env::temp_dir().join(format!("arbiter-hub-amend-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let hub = SwarmHub::new(base.join("home"), base.join("bin"));
        let ws_id = Uuid::new_v4();

        let mut t_doing = mk_flow_task("1.1", "进行中任务");
        t_doing.status = SwarmTaskStatus::Doing;
        let mut t_review = mk_flow_task("1.2", "待审任务");
        t_review.status = SwarmTaskStatus::Review;
        let t_todo = mk_flow_task("1.3", "待办任务");

        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.entry(ws_id).or_default();
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "planner-1",
                "lead",
                "claude",
                "Claude Code",
                None,
                Some("planning"),
                None,
            ));
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "coder-1",
                "coder",
                "codex",
                "Codex",
                None,
                Some("implement"),
                None,
            ));
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "rev-1",
                "reviewer",
                "agy",
                "Antigravity",
                None,
                Some("critic"),
                None,
            ));
            ws.terminals.push(spawn_dummy_terminal(
                ws_id,
                &base,
                "shell-1",
                "shell",
                "shell",
            ));
            ws.flow_config = Some(WorkspaceFlowConfig {
                mode: FlowMode::Scratch,
                advance_mode: AdvanceMode::Auto,
                ..Default::default()
            });
            ws.flow_overlays.insert(
                "_scratch".to_string(),
                FlowRuntimeOverlay {
                    next_scratch_id: 4,
                    tasks: vec![t_doing, t_review, t_todo],
                    checks: vec![FlowCheckItem {
                        id: "C-1".to_string(),
                        name: "cargo test".to_string(),
                        kind: FlowCheckKind::Command,
                        repo_name: None,
                        command: "cargo test".to_string(),
                        required: true,
                        status: FlowCheckStatus::Passed,
                        exit_code: Some(0),
                        output_tail: "ok".to_string(),
                        updated_at: 1,
                    }],
                    next_check_id: 2,
                    ..Default::default()
                },
            );
        }

        let rev = hub
            .flow_amend_requirement_ex(ws_id, "增加外部漂移提示".to_string(), "user", true, None)
            .unwrap();
        assert_eq!(rev, 2);

        let ov = hub.flow_get_overlay(ws_id);
        assert_eq!(ov.proposal_version, 2);
        assert_eq!(ov.design_synced_version, 1);
        assert!(ov.tasks[0].stale);
        assert!(ov.tasks[1].stale);
        assert!(!ov.tasks[2].stale);
        assert_eq!(ov.checks[0].status, FlowCheckStatus::Stale);
        assert!(has_stale_or_drifted_state(&ov));

        let cfg = hub.workspace_flow_config(ws_id);
        assert_eq!(cfg.amendments.len(), 1);
        assert!(cfg.amendments[0].only_proposal);
        assert_eq!(cfg.amendments[0].proposal_version, 2);

        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            assert!(ws.inboxes.get("coder-1").map_or(true, |q| q.is_empty()));
            assert!(ws.inboxes.get("rev-1").map_or(true, |q| q.is_empty()));
            assert!(ws.inboxes.get("planner-1").map_or(true, |q| q.is_empty()));
            assert!(!ws.inboxes.contains_key("shell-1"));
            assert!(
                ws.timeline
                    .iter()
                    .any(|e| e.kind == "spec_amend" && e.summary.contains("增加外部漂移提示"))
            );
        }

        // Auto 自动续派仍被 has_stale_or_drifted_state 阻断
        let (_, auto_blocked) = hub.flow_approve_task(ws_id, "1.2", "user", None).unwrap();
        assert!(auto_blocked.is_none());
        assert_eq!(hub.flow_get_overlay(ws_id).tasks[2].status, SwarmTaskStatus::Todo);

        // only_proposal = false 时仅定向通知 planner-1，不向 coder-1 / rev-1 广播暂停消息
        let rev3 = hub
            .flow_amend_requirement_ex(ws_id, "同步修订技术方案".to_string(), "user", false, None)
            .unwrap();
        assert_eq!(rev3, 3);
        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            assert!(ws.inboxes.get("coder-1").map_or(true, |q| q.is_empty()));
            assert!(ws.inboxes.get("rev-1").map_or(true, |q| q.is_empty()));
            let planner_q = ws.inboxes.get("planner-1").unwrap();
            assert_eq!(planner_q.len(), 1);
            assert!(planner_q[0].content.contains("更新 proposal.md / design.md"));
        }

        // 基线持久化与设计同步原语验证
        let bl = ProposalBaseline {
            content_sha256: "abc123".to_string(),
            version: 2,
            git_commit: Some("deadbeef".to_string()),
            recorded_at: 12345,
            snapshot_rel_path: String::new(),
        };
        hub.flow_set_proposal_baseline(ws_id, bl.clone(), "# Proposal v2")
            .unwrap();
        assert_eq!(
            hub.flow_read_proposal_baseline_snapshot(ws_id).as_deref(),
            Some("# Proposal v2")
        );

        hub.flow_mark_proposal_version(ws_id, 4, true).unwrap();
        let ov3 = hub.flow_get_overlay(ws_id);
        assert_eq!(ov3.proposal_version, 4);
        assert!(is_proposal_design_drifted(&ov3));

        let synced_bl = ProposalBaseline {
            content_sha256: "def456".to_string(),
            version: 4,
            git_commit: None,
            recorded_at: 12346,
            snapshot_rel_path: String::new(),
        };
        hub.flow_mark_design_synced(ws_id, 4, Some((synced_bl, "# Proposal v4".to_string())), true)
            .unwrap();
        let ov_synced = hub.flow_get_overlay(ws_id);
        assert_eq!(ov_synced.design_synced_version, 4);
        assert!(!has_stale_or_drifted_state(&ov_synced));
        assert_eq!(
            hub.flow_read_proposal_baseline_snapshot(ws_id).as_deref(),
            Some("# Proposal v4")
        );

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn content_drift_dedupe_sync_in_progress_and_ipc_sync_design() {
        let base = std::env::temp_dir().join(format!("arbiter-hub-sync-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let spec_root = base.join("spec_root");
        let chg_dir = spec_root.join("openspec").join("changes").join("demo-sync");
        fs::create_dir_all(&chg_dir).unwrap();
        let proposal_v2 = "<!-- arbiter:proposal-version: v2 -->\n# Demo Sync\n更新正文";
        fs::write(chg_dir.join("proposal.md"), proposal_v2).unwrap();

        let hub = SwarmHub::new(base.join("home"), base.join("bin"));
        let ws_id = Uuid::new_v4();

        let mut t_doing = mk_flow_task("1.1", "进行中任务");
        t_doing.status = SwarmTaskStatus::Doing;
        let t_todo = mk_flow_task("1.2", "待办任务");
        let mut t_review = mk_flow_task("1.3", "待审任务");
        t_review.status = SwarmTaskStatus::Review;

        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.entry(ws_id).or_default();
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "coder-1",
                "coder",
                "codex",
                "Codex",
                None,
                Some("implement"),
                None,
            ));
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "rev-1",
                "reviewer",
                "agy",
                "Antigravity",
                None,
                Some("critic"),
                None,
            ));
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "planner-1",
                "lead",
                "claude",
                "Claude Code",
                None,
                Some("planning"),
                None,
            ));
            ws.flow_config = Some(WorkspaceFlowConfig {
                mode: FlowMode::SpecDriven,
                advance_mode: AdvanceMode::Auto,
                spec_root: Some(spec_root.clone()),
                active_change: Some("demo-sync".to_string()),
                ..Default::default()
            });
            ws.flow_overlays.insert(
                "demo-sync".to_string(),
                FlowRuntimeOverlay {
                    tasks: vec![t_doing, t_todo, t_review],
                    checks: vec![FlowCheckItem {
                        id: "C-1".to_string(),
                        name: "cargo test".to_string(),
                        kind: FlowCheckKind::Command,
                        repo_name: None,
                        command: "cargo test".to_string(),
                        required: true,
                        status: FlowCheckStatus::Passed,
                        exit_code: Some(0),
                        output_tail: "ok".to_string(),
                        updated_at: 1,
                    }],
                    proposal_version: 1,
                    design_synced_version: 1,
                    ..Default::default()
                },
            );
        }

        // 同一 sha256 首次触发返回 true 并记入 timeline，第二次去重返回 false 且不重复记录也不向终端广播
        let sha_a = compute_sha256_hex(proposal_v2);
        assert!(
            hub.flow_mark_proposal_content_drifted(ws_id, &sha_a, 1, Some("产品修改了正文"))
                .unwrap()
        );
        assert!(
            !hub.flow_mark_proposal_content_drifted(ws_id, &sha_a, 1, Some("产品修改了正文"))
                .unwrap()
        );
        let ov_drifted = hub.flow_get_overlay(ws_id);
        assert!(ov_drifted.proposal_content_drifted);
        assert!(is_proposal_design_drifted(&ov_drifted));
        assert!(has_stale_or_drifted_state(&ov_drifted));
        assert!(ov_drifted.tasks[0].stale);
        assert!(!ov_drifted.tasks[1].stale);
        assert!(ov_drifted.tasks[2].stale);
        assert_eq!(ov_drifted.checks[0].status, FlowCheckStatus::Stale);
        assert_eq!(ov_drifted.last_drift_alert_sha256.as_deref(), Some(sha_a.as_str()));
        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            assert!(ws.inboxes.get("coder-1").map_or(true, |q| q.is_empty()));
            assert!(ws.inboxes.get("rev-1").map_or(true, |q| q.is_empty()));
            assert!(ws.inboxes.get("planner-1").map_or(true, |q| q.is_empty()));
            let drift_events: Vec<&TimelineEvent> = ws
                .timeline
                .iter()
                .filter(|e| e.kind == "proposal_drift")
                .collect();
            assert_eq!(drift_events.len(), 1);
            assert!(drift_events[0].summary.contains("产品修改了正文"));
        }

        // Auto 自动续派仍被 has_stale_or_drifted_state 阻断
        let (_, auto_blocked) = hub.flow_approve_task(ws_id, "1.3", "user", None).unwrap();
        assert!(auto_blocked.is_none());
        assert_eq!(hub.flow_get_overlay(ws_id).tasks[1].status, SwarmTaskStatus::Todo);

        // 标记同步中
        hub.flow_set_design_sync_in_progress(ws_id, true).unwrap();
        assert!(hub.flow_get_overlay(ws_id).design_sync_in_progress);

        // 通过 IPC SpecSyncDesign 读取磁盘 proposal.md 闭合漂移并刷新基线
        let resp = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "planner-1".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::SpecSyncDesign,
        });
        assert!(resp.ok, "SpecSyncDesign 失败: {}", resp.message);
        assert_eq!(
            resp.data
                .as_ref()
                .and_then(|d| d.get("synced_version"))
                .and_then(|v| v.as_u64()),
            Some(2)
        );

        let ov_synced = hub.flow_get_overlay(ws_id);
        assert_eq!(ov_synced.proposal_version, 2);
        assert_eq!(ov_synced.design_synced_version, 2);
        assert!(!ov_synced.proposal_content_drifted);
        assert!(!ov_synced.design_sync_in_progress);
        assert!(ov_synced.last_drift_alert_sha256.is_none());
        assert!(!has_stale_or_drifted_state(&ov_synced));
        assert_eq!(
            ov_synced
                .proposal_baseline
                .as_ref()
                .map(|b| b.content_sha256.as_str()),
            Some(sha_a.as_str())
        );
        assert_eq!(
            hub.flow_read_proposal_baseline_snapshot(ws_id).as_deref(),
            Some(proposal_v2)
        );
        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            assert!(
                ws.timeline
                    .iter()
                    .any(|e| e.kind == "design_synced" && e.summary.contains("planner-1"))
            );
        }

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn flow_manual_complete_all_unfinished_states_and_checks_tasks_md() {
        let base = std::env::temp_dir().join(format!(
            "arbiter-hub-manual-complete-states-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let spec_root = base.join("spec_root");
        let chg_dir = spec_root.join("openspec").join("changes").join("demo-manual");
        fs::create_dir_all(&chg_dir).unwrap();
        let tasks_md = chg_dir.join("tasks.md");
        fs::write(
            &tasks_md,
            "# Tasks\n\n## 1. Core\n- [ ] 1.1 待办任务\n- [ ] 1.2 进行中任务\n- [ ] 1.3 待审查任务\n- [x] 1.4 已完成任务\n",
        )
        .unwrap();

        let hub = SwarmHub::new(base.join("home"), base.join("bin"));
        let ws_id = Uuid::new_v4();

        let mut t1 = mk_flow_task("1.1", "待办任务");
        t1.status = SwarmTaskStatus::Todo;
        t1.depends_on = vec!["1.2".to_string()];

        let mut t2 = mk_flow_task("1.2", "进行中任务");
        t2.status = SwarmTaskStatus::Doing;
        t2.stop_hook_hint = true;
        t2.escalated = true;
        t2.findings.push(ReviewFinding {
            id: "F-1".to_string(),
            severity: "major".to_string(),
            repo: String::new(),
            file: "src/lib.rs".to_string(),
            line: 10,
            comment: "待修复".to_string(),
            author: "rev-1".to_string(),
            resolved: false,
        });

        let mut t3 = mk_flow_task("1.3", "待审查任务");
        t3.status = SwarmTaskStatus::Review;
        t3.findings.push(ReviewFinding {
            id: "F-2".to_string(),
            severity: "minor".to_string(),
            repo: String::new(),
            file: "src/main.rs".to_string(),
            line: 20,
            comment: "建议优化".to_string(),
            author: "rev-1".to_string(),
            resolved: false,
        });

        let mut t4 = mk_flow_task("1.4", "已完成任务");
        t4.status = SwarmTaskStatus::Done;

        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.entry(ws_id).or_default();
            ws.flow_config = Some(WorkspaceFlowConfig {
                mode: FlowMode::SpecDriven,
                spec_root: Some(spec_root.clone()),
                active_change: Some("demo-manual".to_string()),
                ..Default::default()
            });
            ws.flow_overlays.insert(
                "demo-manual".to_string(),
                FlowRuntimeOverlay {
                    tasks: vec![t1, t2, t3, t4],
                    ..Default::default()
                },
            );
        }

        // 1.1 (Todo 且含未完成前置依赖 1.2) 可直接人工完成
        let (done1, auto1) = hub
            .flow_manual_complete_task(ws_id, "1.1", "@user", None)
            .unwrap();
        assert!(auto1.is_none());
        assert_eq!(done1.status, SwarmTaskStatus::Done);
        assert_eq!(done1.history.last().unwrap().kind, "manual_completed");
        assert_eq!(done1.history.last().unwrap().actor, "user");
        assert_eq!(done1.history.last().unwrap().note, "人工标记完成");

        // 1.2 (Doing 且含 stop_hook_hint/escalated/未解决 finding) 可直接人工完成并清零状态
        let (done2, auto2) = hub
            .flow_manual_complete_task(ws_id, "1.2", "user", Some("  人工确认完成  ".to_string()))
            .unwrap();
        assert!(auto2.is_none());
        assert_eq!(done2.status, SwarmTaskStatus::Done);
        assert!(!done2.stop_hook_hint);
        assert!(!done2.escalated);
        assert!(done2.findings.iter().all(|f| f.resolved));
        assert_eq!(done2.note, "人工确认完成");
        assert_eq!(done2.history.last().unwrap().kind, "manual_completed");
        assert_eq!(done2.history.last().unwrap().note, "人工确认完成");

        // 1.3 (Review) 可直接人工完成并清零未解决 finding
        let (done3, auto3) = hub
            .flow_manual_complete_task(ws_id, "1.3", "user", None)
            .unwrap();
        assert!(auto3.is_none());
        assert_eq!(done3.status, SwarmTaskStatus::Done);
        assert!(done3.findings.iter().all(|f| f.resolved));
        assert_eq!(done3.history.last().unwrap().kind, "manual_completed");

        // 1.4 已完成时再次调用返回明确错误
        let err = hub
            .flow_manual_complete_task(ws_id, "1.4", "user", None)
            .unwrap_err();
        assert!(err.to_string().contains("任务 #1.4 已完成"));

        // 验证 tasks.md 已原子勾选 1.1 / 1.2 / 1.3
        let md_after = fs::read_to_string(&tasks_md).unwrap();
        assert!(md_after.contains("- [x] 1.1 待办任务"));
        assert!(md_after.contains("- [x] 1.2 进行中任务"));
        assert!(md_after.contains("- [x] 1.3 待审查任务"));
        assert!(md_after.contains("- [x] 1.4 已完成任务"));

        // 验证 overlay 已落盘
        let disk_path = base
            .join("home")
            .join("workspaces")
            .join(ws_id.to_string())
            .join("flows")
            .join("demo-manual.json");
        let disk_ov: FlowRuntimeOverlay =
            serde_json::from_str(&fs::read_to_string(&disk_path).unwrap()).unwrap();
        assert_eq!(disk_ov.tasks[0].status, SwarmTaskStatus::Done);
        assert_eq!(
            disk_ov.tasks[0].history.last().unwrap().kind,
            "manual_completed"
        );

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn flow_manual_complete_auto_advance_and_stale_drift_guards() {
        let base = std::env::temp_dir().join(format!(
            "arbiter-hub-manual-complete-auto-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let hub = SwarmHub::new(base.join("home"), base.join("bin"));
        let ws_id = Uuid::new_v4();

        let mut t1 = mk_flow_task("1.1", "首项任务");
        t1.status = SwarmTaskStatus::Doing;
        t1.assignee = Some("coder-1".to_string());

        let mut t2 = mk_flow_task("1.2", "依赖 1.1 的后续任务");
        t2.status = SwarmTaskStatus::Todo;
        t2.depends_on = vec!["1.1".to_string()];

        let mut t3 = mk_flow_task("1.3", "依赖 1.2 的任务");
        t3.status = SwarmTaskStatus::Todo;
        t3.depends_on = vec!["1.2".to_string()];

        let mut t4 = mk_flow_task("1.4", "额外待办任务");
        t4.status = SwarmTaskStatus::Todo;

        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.entry(ws_id).or_default();
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "coder-1",
                "coder",
                "codex",
                "Codex",
                None,
                Some("implement"),
                None,
            ));
            ws.flow_config = Some(WorkspaceFlowConfig {
                mode: FlowMode::Scratch,
                advance_mode: AdvanceMode::Auto,
                ..Default::default()
            });
            ws.flow_overlays.insert(
                "_scratch".to_string(),
                FlowRuntimeOverlay {
                    next_scratch_id: 5,
                    tasks: vec![t1, t2, t3, t4],
                    proposal_version: 2,
                    design_synced_version: 2,
                    ..Default::default()
                },
            );
        }

        // 无漂移/stale 且 Auto 模式：完成 1.1 后自动续派已解锁的 1.2
        let (done1, auto1) = hub
            .flow_manual_complete_task(ws_id, "1.1", "user", None)
            .unwrap();
        assert_eq!(done1.status, SwarmTaskStatus::Done);
        assert_eq!(auto1.as_deref(), Some("1.2"));
        let ov1 = hub.flow_get_overlay(ws_id);
        assert_eq!(ov1.tasks[1].status, SwarmTaskStatus::Doing);
        assert_eq!(ov1.tasks[1].assignee.as_deref(), Some("coder-1"));

        // 当前任务自身带 stale 时：允许完成且清除 stale，但严格阻断自动续派
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            let ov = ws.flow_overlays.get_mut("_scratch").unwrap();
            ov.tasks[1].stale = true;
        }
        let (done2, auto2) = hub
            .flow_manual_complete_task(ws_id, "1.2", "user", None)
            .unwrap();
        assert_eq!(done2.status, SwarmTaskStatus::Done);
        assert!(!done2.stale);
        assert!(auto2.is_none());
        let ov2 = hub.flow_get_overlay(ws_id);
        assert_eq!(ov2.tasks[2].status, SwarmTaskStatus::Todo);

        // 其他任务存在 stale 时：允许完成 1.3，但阻断向 1.4 自动续派
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            let ov = ws.flow_overlays.get_mut("_scratch").unwrap();
            ov.tasks[3].stale = true;
            ov.tasks.push(mk_flow_task("1.5", "后续任务 1.5"));
        }
        let (done3, auto3) = hub
            .flow_manual_complete_task(ws_id, "1.3", "user", None)
            .unwrap();
        assert_eq!(done3.status, SwarmTaskStatus::Done);
        assert!(auto3.is_none());

        // 版本漂移 (proposal_version > design_synced_version) 时：允许完成 1.4，但阻断自动续派
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            let ov = ws.flow_overlays.get_mut("_scratch").unwrap();
            ov.tasks[3].stale = false;
            ov.proposal_version = 3;
            ov.design_synced_version = 2;
        }
        let (done4, auto4) = hub
            .flow_manual_complete_task(ws_id, "1.4", "user", None)
            .unwrap();
        assert_eq!(done4.status, SwarmTaskStatus::Done);
        assert!(auto4.is_none());

        // 内容哈希漂移 (proposal_content_drifted = true) 时：允许完成 1.5，但阻断自动续派
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            let ov = ws.flow_overlays.get_mut("_scratch").unwrap();
            ov.proposal_version = 3;
            ov.design_synced_version = 3;
            ov.proposal_content_drifted = true;
            ov.tasks.push(mk_flow_task("1.6", "后续任务 1.6"));
        }
        let (done5, auto5) = hub
            .flow_manual_complete_task(ws_id, "1.5", "user", None)
            .unwrap();
        assert_eq!(done5.status, SwarmTaskStatus::Done);
        assert!(auto5.is_none());
        assert_eq!(hub.flow_get_overlay(ws_id).tasks[5].status, SwarmTaskStatus::Todo);

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn flow_mark_parallel_tasks_doing_validates_unblocked_todo_and_persists() {
        let base = std::env::temp_dir().join(format!(
            "arbiter-hub-parallel-doing-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let hub = SwarmHub::new(base.join("home"), base.join("bin"));
        let ws_id = Uuid::new_v4();

        let mut t_wave1_a = mk_flow_task("1.1", "Wave 1 任务 A");
        t_wave1_a.status = SwarmTaskStatus::Todo;
        t_wave1_a.stop_hook_hint = true;

        let mut t_wave1_b = mk_flow_task("1.2", "Wave 1 任务 B");
        t_wave1_b.status = SwarmTaskStatus::Todo;
        t_wave1_b.stop_hook_hint = true;

        let mut t_wave2_blocked = mk_flow_task("2.1", "Wave 2 依赖 1.1");
        t_wave2_blocked.status = SwarmTaskStatus::Todo;
        t_wave2_blocked.depends_on = vec!["1.1".to_string()];

        let mut t_already_doing = mk_flow_task("3.1", "已在进行中任务");
        t_already_doing.status = SwarmTaskStatus::Doing;
        t_already_doing.assignee = Some("other-coder".to_string());

        let mut t_already_done = mk_flow_task("3.2", "已完成任务");
        t_already_done.status = SwarmTaskStatus::Done;

        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.entry(ws_id).or_default();
            ws.flow_config = Some(WorkspaceFlowConfig {
                mode: FlowMode::Scratch,
                ..Default::default()
            });
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "other-coder",
                "coder",
                "codex",
                "Codex",
                None,
                Some("implement"),
                None,
            ));
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "coder-1",
                "coder",
                "codex",
                "Codex",
                None,
                Some("implement"),
                None,
            ));
            ws.flow_overlays.insert(
                "_scratch".to_string(),
                FlowRuntimeOverlay {
                    next_scratch_id: 6,
                    tasks: vec![
                        t_wave1_a,
                        t_wave1_b,
                        t_wave2_blocked,
                        t_already_doing,
                        t_already_done,
                    ],
                    ..Default::default()
                },
            );
        }

        // 空 assignee 返回错误
        assert!(
            hub.flow_mark_parallel_tasks_doing(ws_id, &["1.1".to_string()], " @ ")
                .is_err()
        );

        // 传入包含重复、未阻塞 Todo、受阻 Wave 2、已 Doing/Done 与不存在 key（E21 二次校验）
        let keys = vec![
            "1.2".to_string(),
            "1.1".to_string(),
            "1.2".to_string(),
            "2.1".to_string(),
            "3.1".to_string(),
            "3.2".to_string(),
            "9.9".to_string(),
        ];
        let moved = hub
            .flow_mark_parallel_tasks_doing(ws_id, &keys, " @coder-1 ")
            .unwrap();
        let moved_keys: Vec<&str> = moved.iter().map(|t| t.key.as_str()).collect();
        assert_eq!(moved_keys, vec!["1.2", "1.1"]);

        for t in &moved {
            assert_eq!(t.status, SwarmTaskStatus::Doing);
            assert_eq!(t.assignee.as_deref(), Some("coder-1"));
            assert!(!t.stop_hook_hint);
            let ev = t.history.last().unwrap();
            assert_eq!(ev.kind, "parallel_dispatched");
            assert_eq!(ev.actor, "coder-1");
            assert_eq!(ev.note, "一键并行开发已派发，转入进行中");
        }

        let ov = hub.flow_get_overlay(ws_id);
        assert_eq!(ov.tasks[0].status, SwarmTaskStatus::Doing);
        assert_eq!(ov.tasks[1].status, SwarmTaskStatus::Doing);
        // Wave 2 阻塞任务保持 Todo
        assert_eq!(ov.tasks[2].status, SwarmTaskStatus::Todo);
        assert!(ov.tasks[2].assignee.is_none());
        // 原 Doing / Done 任务未被覆盖
        assert_eq!(ov.tasks[3].status, SwarmTaskStatus::Doing);
        assert_eq!(ov.tasks[3].assignee.as_deref(), Some("other-coder"));
        assert_eq!(ov.tasks[4].status, SwarmTaskStatus::Done);

        // 验证已落盘与 timeline 记录
        let disk_path = base
            .join("home")
            .join("workspaces")
            .join(ws_id.to_string())
            .join("flows")
            .join("_scratch.json");
        let disk_ov: FlowRuntimeOverlay =
            serde_json::from_str(&fs::read_to_string(&disk_path).unwrap()).unwrap();
        assert_eq!(disk_ov.tasks[0].status, SwarmTaskStatus::Doing);
        assert_eq!(disk_ov.tasks[1].status, SwarmTaskStatus::Doing);
        assert_eq!(disk_ov.tasks[2].status, SwarmTaskStatus::Todo);

        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            let tl: Vec<&TimelineEvent> = ws
                .timeline
                .iter()
                .filter(|e| e.kind == "parallel_dispatched")
                .collect();
            assert_eq!(tl.len(), 1);
            assert_eq!(tl[0].to, "coder-1");
            assert!(tl[0].summary.contains("1.2, 1.1"));
        }

        // 再次调用仅传已 Doing/阻塞/不存在任务时应返回空且不重复写 timeline
        let moved_again = hub
            .flow_mark_parallel_tasks_doing(
                ws_id,
                &["1.1".to_string(), "2.1".to_string(), "3.2".to_string()],
                "coder-1",
            )
            .unwrap();
        assert!(moved_again.is_empty());
        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            assert_eq!(
                ws.timeline
                    .iter()
                    .filter(|e| e.kind == "parallel_dispatched")
                    .count(),
                1
            );
        }

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn set_terminal_auto_title_respects_custom_title_and_persists() {
        let base =
            std::env::temp_dir().join(format!("arbiter-hub-autotitle-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let hub = SwarmHub::new(base.join("home"), base.join("bin"));
        let ws_id = Uuid::new_v4();

        let t_auto = spawn_dummy_terminal(ws_id, &base, "coder-auto", "implementer", "claude");
        let _ = t_auto.set_session_id(Some("sid-auto".to_string()));
        let t_custom =
            spawn_dummy_terminal(ws_id, &base, "coder-custom", "implementer", "claude");
        let _ = t_custom.set_session_id(Some("sid-custom".to_string()));
        let _ = t_custom.set_custom_title(Some("我的核心调试终端".to_string()));

        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.entry(ws_id).or_default();
            ws.terminals.push(t_auto.clone());
            ws.terminals.push(t_custom.clone());
        }

        // 未手动重命名的会话允许设置自动中文标题并锁定 auto_titled 防探针覆写
        assert!(hub.set_terminal_auto_title(ws_id, "coder-auto", "并行开发 · 需求优化".to_string()));
        assert_eq!(t_auto.display_title(), "并行开发 · 需求优化");
        assert!(t_auto.auto_titled());
        assert!(t_auto.custom_title().is_none());

        // 二次派发同会话可更新为新的阶段中文标题
        assert!(hub.set_terminal_auto_title(ws_id, "coder-auto", "方案规划 · 需求优化".to_string()));
        assert_eq!(t_auto.display_title(), "方案规划 · 需求优化");

        // 已手动设置 custom_title 的会话绝不被覆盖
        assert!(!hub.set_terminal_auto_title(ws_id, "coder-custom", "并行开发 · 需求优化".to_string()));
        assert_eq!(t_custom.display_title(), "我的核心调试终端");
        assert!(!t_custom.auto_titled());

        let recs = hub.workspace_session_records(ws_id);
        let auto_rec = recs.iter().find(|r| r.session_id == "sid-auto").unwrap();
        assert_eq!(auto_rec.title, "方案规划 · 需求优化");
        assert!(auto_rec.auto_titled);
        assert!(auto_rec.custom_title.is_none());

        // 恢复跟随会话自动命名时清除 auto_titled
        hub.set_terminal_custom_title(ws_id, "coder-auto", None);
        assert!(!t_auto.auto_titled());
        let recs2 = hub.workspace_session_records(ws_id);
        let auto_rec2 = recs2.iter().find(|r| r.session_id == "sid-auto").unwrap();
        assert!(!auto_rec2.auto_titled);

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn stage_flow_events_rollback_critic_and_baseline_restore_persist() {
        let base = std::env::temp_dir().join(format!(
            "arbiter-hub-stage-flow-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let spec_root = base.join("spec_root");
        let chg_dir = spec_root.join("openspec").join("changes").join("demo-flow");
        fs::create_dir_all(&chg_dir).unwrap();
        let prop_path = chg_dir.join("proposal.md");
        let baseline_text = "# Demo Flow\n\n## Why\n原始基线正文\n";
        fs::write(&prop_path, baseline_text).unwrap();

        let home = base.join("home");
        let bin = base.join("bin");
        let hub = SwarmHub::new(home.clone(), bin.clone());
        let ws_id = Uuid::new_v4();

        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.entry(ws_id).or_default();
            let cfg = WorkspaceFlowConfig {
                mode: FlowMode::SpecDriven,
                spec_root: Some(spec_root.clone()),
                active_change: Some("demo-flow".to_string()),
                ..Default::default()
            };
            ws.flow_config = Some(cfg.clone());
            hub.save_flow_config_disk(ws_id, &cfg);
        }

        // 1. 先通过 spec sync-design 建立 v1 基线快照
        let v1 = hub.flow_sync_design_from_disk(ws_id, "planner-1").unwrap();
        assert_eq!(v1, 1);

        // 2. 记录显式阶段流转事件
        hub.flow_record_stage_event(
            ws_id,
            StageFlowEvent {
                timestamp: 0,
                stage: "requirement".to_string(),
                from_step: 2,
                to_step: 3,
                kind: StageFlowKind::Advance,
                actor: "user".to_string(),
                note: "需求定稿".to_string(),
                archive_source: None,
            },
        )
        .unwrap();

        // 3. 设置与清除 design_critic_reviewed_version
        hub.flow_set_design_critic_reviewed(ws_id, Some(1), "rev-1", None)
            .unwrap();
        let ov = hub.flow_get_overlay(ws_id);
        assert_eq!(ov.design_critic_reviewed_version, Some(1));
        assert_eq!(ov.stage_history.len(), 2);
        assert_eq!(ov.stage_history[1].kind, StageFlowKind::Advance);

        hub.flow_set_design_critic_reviewed(ws_id, None, "user", Some("重审方案"))
            .unwrap();
        let ov = hub.flow_get_overlay(ws_id);
        assert_eq!(ov.design_critic_reviewed_version, None);
        assert_eq!(ov.stage_history.len(), 3);
        assert_eq!(ov.stage_history[2].kind, StageFlowKind::Rollback);
        assert_eq!(ov.stage_history[2].note, "重审方案");

        // 4. 撤销「已同步」状态重新标脏退回基线对齐
        hub.flow_mark_design_dirty_rollback(ws_id, "user", None)
            .unwrap();
        let ov = hub.flow_get_overlay(ws_id);
        assert!(ov.proposal_content_drifted);
        assert_eq!(ov.design_synced_version, 0);
        assert!(is_proposal_design_drifted(&ov));
        assert_eq!(ov.stage_history.len(), 4);
        assert_eq!(ov.stage_history[3].kind, StageFlowKind::Rollback);
        assert_eq!(ov.stage_history[3].to_step, 1);

        // 5. 修改磁盘 proposal.md 后恢复至基线快照
        fs::write(&prop_path, "# Demo Flow\n\n## Why\n被外部误改的内容\n").unwrap();
        let restored_ver = hub
            .flow_restore_proposal_baseline_snapshot(ws_id, "user", None)
            .unwrap();
        assert_eq!(restored_ver, 1);
        assert_eq!(fs::read_to_string(&prop_path).unwrap(), baseline_text);
        let ov = hub.flow_get_overlay(ws_id);
        assert!(!ov.proposal_content_drifted);
        assert_eq!(ov.proposal_version, 1);
        assert_eq!(ov.stage_history.len(), 5);
        assert_eq!(ov.stage_history[4].kind, StageFlowKind::Rollback);
        assert_eq!(ov.stage_history[4].stage, "requirement");

        // 6. 新建 SwarmHub 实例验证磁盘持久化恢复完整
        hub.shutdown_all();
        let hub2 = SwarmHub::new(home, bin);
        let ov_reloaded = hub2.flow_get_overlay(ws_id);
        assert_eq!(ov_reloaded.stage_history.len(), 5);
        assert_eq!(ov_reloaded.design_critic_reviewed_version, None);
        assert!(!ov_reloaded.proposal_content_drifted);
        hub2.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn spec_promote_writes_clean_header_and_sync_design_tracks_sha256_without_comment() {
        let base = std::env::temp_dir().join(format!(
            "arbiter-hub-promote-sha-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let spec_root = base.join("spec_root");
        fs::create_dir_all(spec_root.join("openspec").join("changes")).unwrap();

        let hub = SwarmHub::new(base.join("home"), base.join("bin"));
        let ws_id = Uuid::new_v4();
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.entry(ws_id).or_default();
            let cfg = WorkspaceFlowConfig {
                mode: FlowMode::Scratch,
                spec_root: Some(spec_root.clone()),
                ..Default::default()
            };
            ws.flow_config = Some(cfg.clone());
            hub.save_flow_config_disk(ws_id, &cfg);
        }

        // 1. spec_promote 新建 proposal.md 首行直接为 # 标题，绝不注入私有版本注释头
        let promote_resp = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-1".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::SpecPromote {
                slug: "clean-prop".to_string(),
                title: Some("无私有头提案".to_string()),
                summary: Some("去除私有版本注释头".to_string()),
                discovery_id: None,
                result_file: None,
                quick: false,
            },
        });
        assert!(promote_resp.ok, "SpecPromote 失败: {}", promote_resp.message);
        let prop_path = spec_root
            .join("openspec")
            .join("changes")
            .join("clean-prop")
            .join("proposal.md");
        let promoted_md = fs::read_to_string(&prop_path).unwrap();
        assert!(promoted_md.starts_with("# 无私有头提案\n"));
        assert!(!promoted_md.contains("arbiter:proposal-version"));

        // 2. 首次 spec_sync_design 建立 v1 基线
        let sync1 = hub.flow_sync_design_from_disk(ws_id, "planner-1").unwrap();
        assert_eq!(sync1, 1);

        // 3. 外部直接修改 proposal.md（不含任何注释版本号），标记漂移后执行 spec_sync_design 自动升版至 v2 并闭合
        let edited_md = "# 无私有头提案\n\n## Why\n外部工具新增内容\n";
        fs::write(&prop_path, edited_md).unwrap();
        let sha2 = compute_sha256_hex(edited_md);
        assert!(
            hub.flow_mark_proposal_content_drifted(ws_id, &sha2, 1, Some("外部修订"))
                .unwrap()
        );
        let sync2 = hub.flow_sync_design_from_disk(ws_id, "planner-1").unwrap();
        assert_eq!(sync2, 2);
        let ov2 = hub.flow_get_overlay(ws_id);
        assert_eq!(ov2.proposal_version, 2);
        assert_eq!(ov2.design_synced_version, 2);
        assert!(!ov2.proposal_content_drifted);
        assert_eq!(
            ov2.proposal_baseline
                .as_ref()
                .map(|b| b.content_sha256.as_str()),
            Some(sha2.as_str())
        );

        // 4. 存量文件若带有更高注释版本号（如 v5），只读兼容且不降级
        let legacy_v5 = "<!-- arbiter:proposal-version: v5 -->\n\n# 无私有头提案\n\n## Why\n存量高版本\n";
        fs::write(&prop_path, legacy_v5).unwrap();
        let sync5 = hub.flow_sync_design_from_disk(ws_id, "planner-1").unwrap();
        assert_eq!(sync5, 5);
        let ov5 = hub.flow_get_overlay(ws_id);
        assert_eq!(ov5.proposal_version, 5);
        assert_eq!(ov5.design_synced_version, 5);

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn baseline_snapshot_path_rejects_traversal_and_absolute_paths() {
        let base = std::env::temp_dir().join(format!(
            "arbiter-hub-baseline-sec-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let home = base.join("home");
        let spec_root = base.join("spec_root");
        let chg_dir = spec_root.join("openspec").join("changes").join("demo-sec");
        fs::create_dir_all(&chg_dir).unwrap();
        let initial_proposal = "# Demo Security\n\n## Why\n原始合法内容\n";
        let prop_path = chg_dir.join("proposal.md");
        fs::write(&prop_path, initial_proposal).unwrap();

        let hub = SwarmHub::new(home.clone(), base.join("bin"));
        let ws_id = Uuid::new_v4();
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.entry(ws_id).or_default();
            let cfg = WorkspaceFlowConfig {
                mode: FlowMode::SpecDriven,
                active_change: Some("demo-sec".to_string()),
                spec_root: Some(spec_root.clone()),
                ..Default::default()
            };
            ws.flow_config = Some(cfg.clone());
            hub.save_flow_config_disk(ws_id, &cfg);
        }

        // 先建立合法基线快照，并构造一个位于 ws_dir 外的真实文件
        hub.flow_sync_design_from_disk(ws_id, "planner-1").unwrap();
        assert_eq!(
            hub.flow_read_proposal_baseline_snapshot(ws_id).as_deref(),
            Some(initial_proposal)
        );
        let ws_dir = home.join("workspaces").join(ws_id.to_string());
        let outside_file = home.join("workspaces").join("outside.md");
        fs::write(&outside_file, "SECRET_OUTSIDE_CONTENT").unwrap();

        // 写入入口也拒绝越界路径
        let bad_bl = ProposalBaseline {
            content_sha256: "bad".to_string(),
            version: 2,
            git_commit: None,
            recorded_at: 100,
            snapshot_rel_path: "../outside.md".to_string(),
        };
        let write_err = hub
            .flow_set_proposal_baseline(ws_id, bad_bl, "bad")
            .unwrap_err();
        assert!(write_err.to_string().contains("非法的基线快照相对路径"));

        for bad_rel in ["../outside.md", "/etc/passwd"] {
            let helper_err =
                SwarmHub::resolve_safe_baseline_snapshot_path(&ws_dir, "demo-sec", bad_rel)
                    .unwrap_err();
            assert!(
                helper_err.to_string().contains("非法的基线快照相对路径"),
                "预期拒绝 {bad_rel}，实际错误: {helper_err}"
            );

            {
                let mut map = hub.workspaces.lock().unwrap();
                let ws = map.entry(ws_id).or_default();
                let cfg = SwarmHub::ensure_flow_config_locked(&home, ws_id, ws);
                let skey = active_overlay_key(&cfg);
                let overlay = SwarmHub::ensure_overlay_locked(&home, ws_id, ws, &skey);
                overlay.proposal_baseline.as_mut().unwrap().snapshot_rel_path =
                    bad_rel.to_string();
            }

            assert_eq!(
                hub.flow_read_proposal_baseline_snapshot(ws_id),
                None,
                "路径 {bad_rel} 不应越界读取"
            );
            let restore_err = hub
                .flow_restore_proposal_baseline_snapshot(ws_id, "user", None)
                .unwrap_err();
            assert!(
                restore_err.to_string().contains("非法的基线快照相对路径"),
                "路径 {bad_rel} 应返回非法路径错误，实际: {restore_err}"
            );
            assert_eq!(fs::read_to_string(&prop_path).unwrap(), initial_proposal);
        }

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    fn init_git_repo_for_hub_test(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        let run = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&["init"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Test User"]);
        fs::write(dir.join("README.md"), "# repo\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-m", "init"]);
    }

    #[test]
    fn repo_suggest_add_and_remove_lifecycle_works() {
        use arbiter_workspace::{
            RepoMountPlan, SpecHubConfig, SpecHubMode, create_spec_worktree_workspace,
        };

        let base = std::env::temp_dir().join(format!(
            "arbiter-hub-repo-scope-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let home = base.join("home");
        let root_dir = base.join("project");
        let spec_hub_dir = root_dir.join("spec-hub");
        let repo_a_dir = root_dir.join("repo-a");
        let repo_b_dir = root_dir.join("services").join("sub-b");
        let repo_c_dir = root_dir.join("repo-c");

        init_git_repo_for_hub_test(&spec_hub_dir);
        init_git_repo_for_hub_test(&repo_a_dir);
        init_git_repo_for_hub_test(&repo_b_dir);
        init_git_repo_for_hub_test(&repo_c_dir);

        let mut store = ProjectStore::load_from_home(&home).unwrap();
        let proj_id = store.register_or_refresh_project(&root_dir).unwrap();
        store
            .update_project_spec_settings(
                proj_id,
                Some(SpecHubConfig {
                    path: spec_hub_dir.clone(),
                    repo_name: Some("spec-hub".to_string()),
                    mode: SpecHubMode::BranchPr,
                }),
                Default::default(),
                None,
            )
            .unwrap();
        let proj = store.get_project(proj_id).unwrap().clone();

        let plans = vec![
            RepoMountPlan {
                repo_query: "spec-hub".to_string(),
                base_override: None,
                branch_override: None,
                is_spec_hub: true,
                origin_override: None,
            },
            RepoMountPlan {
                repo_query: "repo-a".to_string(),
                base_override: None,
                branch_override: None,
                is_spec_hub: false,
                origin_override: None,
            },
        ];
        let mut ws = create_spec_worktree_workspace(
            &proj,
            "ws-scope",
            Some("feat-scope"),
            Some("8801"),
            None,
            &plans,
        )
        .unwrap();
        ws.worktree_spec_mut().unwrap().ref_repos =
            vec!["sub-b".to_string(), "repo-c".to_string(), "sub-b".to_string()];
        let ws_id = ws.id;
        store.add_workspace(ws).unwrap();

        let store_arc = Arc::new(Mutex::new(store));
        let hub = SwarmHub::new(home.clone(), base.join("bin"));
        hub.attach_project_store(store_arc.clone());

        // 绑定活跃变更及 spec_root，构造 proposal.md 供自动同步验证
        let mounted_spec_hub = {
            let st = store_arc.lock().unwrap();
            st.get_workspace(ws_id)
                .unwrap()
                .worktree_spec()
                .unwrap()
                .mounted_repos
                .iter()
                .find(|r| r.is_spec_hub)
                .unwrap()
                .worktree_path
                .clone()
        };
        let prop_dir = mounted_spec_hub
            .join("openspec")
            .join("changes")
            .join("feat-scope");
        fs::create_dir_all(&prop_dir).unwrap();
        fs::write(prop_dir.join("proposal.md"), "# 范围扩展提案\n").unwrap();

        hub.set_workspace_flow_config(
            ws_id,
            WorkspaceFlowConfig {
                mode: FlowMode::SpecDriven,
                spec_root: Some(mounted_spec_hub.clone()),
                active_change: Some("feat-scope".to_string()),
                change_id: Some("8801".to_string()),
                ..Default::default()
            },
        );
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws_st = map.entry(ws_id).or_default();
            let skey = active_overlay_key(&WorkspaceFlowConfig {
                mode: FlowMode::SpecDriven,
                active_change: Some("feat-scope".to_string()),
                ..Default::default()
            });
            let ov = SwarmHub::ensure_overlay_locked(&home, ws_id, ws_st, &skey);
            ov.design_sync_in_progress = true;
            SwarmHub::save_overlay_disk(&home, ws_id, &skey, ov);
        }

        // 1. handle_repo_suggest 校验：空 reason、未知仓、总仓、挂载状态冲突
        let empty_reason = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-1".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::RepoSuggest {
                repo: "sub-b".to_string(),
                kind: RepoScopeSuggestionKind::Missing,
                reason: "   ".to_string(),
                paused_planning: false,
            },
        });
        assert!(!empty_reason.ok);

        let unknown_repo = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-1".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::RepoSuggest {
                repo: "no-such-repo".to_string(),
                kind: RepoScopeSuggestionKind::Missing,
                reason: "需要此仓".to_string(),
                paused_planning: false,
            },
        });
        assert!(!unknown_repo.ok);

        let hub_reject = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-1".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::RepoSuggest {
                repo: "spec-hub".to_string(),
                kind: RepoScopeSuggestionKind::Redundant,
                reason: "总仓无需修改".to_string(),
                paused_planning: false,
            },
        });
        assert!(!hub_reject.ok);

        // 已挂载仓严禁报 Missing / Reference
        let mounted_missing = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-1".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::RepoSuggest {
                repo: "repo-a".to_string(),
                kind: RepoScopeSuggestionKind::Missing,
                reason: "误报漏选".to_string(),
                paused_planning: false,
            },
        });
        assert!(!mounted_missing.ok);

        let mounted_ref = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-1".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::RepoSuggest {
                repo: "repo-a".to_string(),
                kind: RepoScopeSuggestionKind::Reference,
                reason: "误报参考".to_string(),
                paused_planning: false,
            },
        });
        // 参考仓不再落建议：聚合根下未挂载子仓天然只读，已挂载仓同样无需申报
        assert!(mounted_ref.ok);

        // 未挂载仓严禁报 Redundant / AutoMounted
        let unmounted_redundant = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-1".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::RepoSuggest {
                repo: "sub-b".to_string(),
                kind: RepoScopeSuggestionKind::Redundant,
                reason: "未挂载".to_string(),
                paused_planning: false,
            },
        });
        assert!(!unmounted_redundant.ok);

        // 2. 路径规范化 ./services/sub-b + 同仓 Pending 幂等覆盖 + --pause 清除 design_sync_in_progress
        let sug1 = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-1".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::RepoSuggest {
                repo: "./services/sub-b/".to_string(),
                kind: RepoScopeSuggestionKind::Reference,
                reason: "先参考实现".to_string(),
                paused_planning: false,
            },
        });
        assert!(sug1.ok, "{}", sug1.message);
        assert!(hub.flow_get_overlay(ws_id).design_sync_in_progress);

        let sug2 = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-2".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::RepoSuggest {
                repo: "services/sub-b".to_string(),
                kind: RepoScopeSuggestionKind::Missing,
                reason: "确认必须改代码".to_string(),
                paused_planning: true,
            },
        });
        assert!(sug2.ok, "{}", sug2.message);
        let ov = hub.flow_get_overlay(ws_id);
        assert!(!ov.design_sync_in_progress);
        assert_eq!(ov.repo_scope_suggestions.len(), 1);
        assert_eq!(ov.repo_scope_suggestions[0].repo_name, "sub-b");
        assert_eq!(
            ov.repo_scope_suggestions[0].kind,
            RepoScopeSuggestionKind::Missing
        );
        assert_eq!(ov.repo_scope_suggestions[0].reason, "确认必须改代码");
        assert_eq!(
            ov.repo_scope_suggestions[0].source_agent.as_deref(),
            Some("agy-2")
        );

        let list_resp = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-2".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::RepoSuggestList,
        });
        assert!(list_resp.ok);
        assert_eq!(list_resp.data.as_ref().unwrap().as_array().unwrap().len(), 1);

        // 3. handle_repo_add: 结构化返回、proposal 自动同步、ref_repos 去重、Pending 收敛为 Applied、事件入队
        let seq_before_add = hub.repo_change_seq();
        let add_resp = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-2".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::RepoAdd {
                repos: vec!["services/sub-b".to_string()],
                base: None,
            },
        });
        assert!(add_resp.ok, "RepoAdd 失败: {}", add_resp.message);
        let add_data = add_resp.data.unwrap();
        assert_eq!(add_data["is_multi_repo"], true);
        assert_eq!(add_data["primary_repo"], "repo-a");
        let biz: Vec<&str> = add_data["business_repos"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert_eq!(biz, vec!["repo-a", "sub-b"]);
        assert!(
            add_data["overall_design_path"]
                .as_str()
                .unwrap()
                .ends_with("repo-a/openspec/changes/feat-scope-8801/overall-design.md")
        );
        let synced = add_data["proposal_synced_paths"].as_array().unwrap();
        assert_eq!(synced.len(), 1);
        assert!(
            synced[0]
                .as_str()
                .unwrap()
                .ends_with("sub-b/openspec/changes/feat-scope-8801/proposal.md")
        );
        assert!(Path::new(synced[0].as_str().unwrap()).is_file());

        // ref_repos 中 sub-b 已被自动去重移除，仅保留 repo-c
        {
            let st = store_arc.lock().unwrap();
            let ref_repos = &st
                .get_workspace(ws_id)
                .unwrap()
                .worktree_spec()
                .unwrap()
                .ref_repos;
            assert_eq!(ref_repos, &vec!["repo-c".to_string()]);
        }

        // sub-b 的 Missing 建议已自动收敛为 Applied
        let ov_after_add = hub.flow_get_overlay(ws_id);
        assert_eq!(
            ov_after_add.repo_scope_suggestions[0].status,
            RepoScopeSuggestionStatus::Applied
        );
        assert!(hub.repo_change_seq() > seq_before_add);
        let mounted_events = hub.take_repo_topology_events();
        assert_eq!(
            mounted_events,
            vec![RepoTopologyEvent::Mounted {
                workspace_id: ws_id,
                added_repos: vec!["sub-b".to_string()],
            }]
        );

        // 上报 AutoMounted 建议用于后续卸载收敛验证
        let auto_sug = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-2".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::RepoSuggest {
                repo: "sub-b".to_string(),
                kind: RepoScopeSuggestionKind::AutoMounted,
                reason: "已自动挂载".to_string(),
                paused_planning: false,
            },
        });
        assert!(auto_sug.ok);

        // 4. handle_repo_remove: 总仓拦截 + before_repo_remove 回调 + 锁外并发不覆盖 + 建议收敛 + Removed 事件
        let rm_hub = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-2".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::RepoRemove {
                repo: "spec-hub".to_string(),
                force: true,
            },
        });
        assert!(!rm_hub.ok);

        let hook_paths: Arc<Mutex<Vec<PathBuf>>> = Arc::new(Mutex::new(Vec::new()));
        let hook_paths_ref = hook_paths.clone();
        let store_in_hook = store_arc.clone();
        hub.set_before_repo_remove_hook(Arc::new(move |wt_path| {
            hook_paths_ref.lock().unwrap().push(wt_path.to_path_buf());
            // 在回调内直接获取 store 锁修改 system_prompt，验证 hub 不持 store 锁且重读合并不会覆盖其他字段
            let mut st = store_in_hook.lock().unwrap();
            let mut latest = st.get_workspace(ws_id).unwrap().clone();
            latest.system_prompt = "concurrent-updated-prompt".to_string();
            st.update_workspace(latest).unwrap();
        }));

        let rm_sub_b = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-2".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::RepoRemove {
                repo: "sub-b".to_string(),
                force: true,
            },
        });
        assert!(rm_sub_b.ok, "RepoRemove 失败: {}", rm_sub_b.message);
        let expected_sub_b_wt = proj
            .root_path
            .join(".worktrees")
            .join("ws-scope")
            .join("sub-b");
        assert_eq!(hook_paths.lock().unwrap().as_slice(), &[expected_sub_b_wt.clone()]);
        assert_eq!(
            store_arc
                .lock()
                .unwrap()
                .get_workspace(ws_id)
                .unwrap()
                .system_prompt,
            "concurrent-updated-prompt"
        );
        let rm_events = hub.take_repo_topology_events();
        assert_eq!(
            rm_events,
            vec![RepoTopologyEvent::Removed {
                workspace_id: ws_id,
                repo_name: "sub-b".to_string(),
                worktree_path: expected_sub_b_wt,
            }]
        );
        let ov_after_rm = hub.flow_get_overlay(ws_id);
        let auto_item = ov_after_rm
            .repo_scope_suggestions
            .iter()
            .find(|s| s.kind == RepoScopeSuggestionKind::AutoMounted)
            .unwrap();
        assert_eq!(auto_item.status, RepoScopeSuggestionStatus::Reverted);

        // 最后一个业务仓 repo-a 即使 force=true 也必须被拒绝
        let rm_last = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-2".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::RepoRemove {
                repo: "repo-a".to_string(),
                force: true,
            },
        });
        assert!(!rm_last.ok);

        // set_auto_mount_missing_repos & update_repo_scope_suggestion_status
        hub.set_auto_mount_missing_repos(ws_id, false).unwrap();
        assert!(!hub.workspace_flow_config(ws_id).auto_mount_missing_repos);
        hub.update_repo_scope_suggestion_status(
            ws_id,
            &auto_item.id,
            RepoScopeSuggestionStatus::ConvertedToRef,
        )
        .unwrap();
        let ov_final = hub.flow_get_overlay(ws_id);
        assert_eq!(
            ov_final
                .repo_scope_suggestions
                .iter()
                .find(|s| s.id == auto_item.id)
                .unwrap()
                .status,
            RepoScopeSuggestionStatus::ConvertedToRef
        );

        // 单仓模式或未绑定活跃变更时，handle_repo_add 返回 overall_design_path = null
        // 且卸载时 Pending 的 Redundant -> Applied、Missing -> Dismissed
        hub.set_workspace_flow_config(
            ws_id,
            WorkspaceFlowConfig {
                mode: FlowMode::Scratch,
                ..Default::default()
            },
        );
        let add_scratch = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-2".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::RepoAdd {
                repos: vec!["repo-c".to_string()],
                base: None,
            },
        });
        assert!(add_scratch.ok, "{}", add_scratch.message);
        let scratch_data = add_scratch.data.unwrap();
        assert_eq!(scratch_data["is_multi_repo"], true);
        assert!(scratch_data["overall_design_path"].is_null());

        let _ = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-2".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::RepoSuggest {
                repo: "repo-c".to_string(),
                kind: RepoScopeSuggestionKind::Redundant,
                reason: "无需改动".to_string(),
                paused_planning: false,
            },
        });
        let _ = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-2".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::RepoSuggest {
                repo: "sub-b".to_string(),
                kind: RepoScopeSuggestionKind::Missing,
                reason: "仅作参考".to_string(),
                paused_planning: false,
            },
        });
        let rm_c = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-2".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::RepoRemove {
                repo: "repo-c".to_string(),
                force: true,
            },
        });
        assert!(rm_c.ok, "{}", rm_c.message);
        hub.converge_repo_scope_suggestions_for_repo(ws_id, "sub-b", false);
        let ov_conv = hub.flow_get_overlay(ws_id);
        let red_item = ov_conv
            .repo_scope_suggestions
            .iter()
            .find(|s| s.repo_name == "repo-c" && s.kind == RepoScopeSuggestionKind::Redundant)
            .unwrap();
        assert_eq!(red_item.status, RepoScopeSuggestionStatus::Applied);
        let ref_item = ov_conv
            .repo_scope_suggestions
            .iter()
            .find(|s| s.repo_name == "sub-b" && s.kind == RepoScopeSuggestionKind::Missing)
            .unwrap();
        assert_eq!(ref_item.status, RepoScopeSuggestionStatus::Dismissed);

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn phase_tag_routing_falls_back_to_global_stage_routes_and_excludes_sender() {
        let base = std::env::temp_dir().join(format!("arbiter-hub-stage-route-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let home = base.join("home");
        fs::create_dir_all(&home).unwrap();
        let hub = SwarmHub::new(home.clone(), base.join("bin"));
        let ws_id = Uuid::new_v4();

        // 全局路由配置：planning=claude, critic=agy, implement=codex
        let mut global_routes = StageAgentRoutes::default();
        global_routes.planning.provider_id = Some("claude".to_string());
        global_routes.planning.model = Some("claude-sonnet-4-6".to_string());
        global_routes.critic.provider_id = Some("agy".to_string());
        global_routes.implement.provider_id = Some("codex".to_string());
        hub.save_global_stage_agent_routes(&global_routes).unwrap();

        // 工作区无覆写时回退继承全局 stage_agent_routes.json
        assert_eq!(hub.effective_stage_agent_routes(ws_id), global_routes);

        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.entry(ws_id).or_default();
            // 仅按 provider_id 启动且未打 phase_tag，应能按全局槽位 provider_id 回退命中
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "agy-1",
                "worker",
                "claude",
                "Claude Code",
                Some("claude-sonnet-4-6"),
                None,
                Some("全局规划候选"),
            ));
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "agy-2",
                "worker",
                "agy",
                "Antigravity",
                None,
                None,
                Some("全局挑刺候选"),
            ));
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "agy-3",
                "worker",
                "codex",
                "Codex",
                Some("gpt-5"),
                None,
                Some("全局实施候选"),
            ));
            ws.terminals.push(spawn_dummy_terminal(
                ws_id,
                &base,
                "shell-1",
                "shell",
                "shell",
            ));
        }

        // 严格阶段标签隔离：未打对应 phase_tag 时返回 None（绝不按 provider 或最近输出抓取自由聊天或异阶段终端）
        assert_eq!(
            hub.resolve_stage_agent_in_workspace(ws_id, StageSlot::Planning, None),
            None
        );
        assert_eq!(
            hub.resolve_stage_agent_in_workspace(ws_id, StageSlot::Critic, None),
            None
        );
        assert_eq!(
            hub.resolve_stage_agent_in_workspace(ws_id, StageSlot::Implement, None),
            None
        );

        // 打上对应 phase_tag 后精确匹配，并严格排除发送者自身避免自发自收
        hub.set_terminal_phase_tag_in_workspace(ws_id, "agy-1", Some("planning".to_string()), true);
        hub.set_terminal_phase_tag_in_workspace(ws_id, "agy-2", Some("critic".to_string()), true);
        hub.set_terminal_phase_tag_in_workspace(ws_id, "agy-3", Some("implement".to_string()), true);
        assert_eq!(
            hub.resolve_stage_agent_in_workspace(ws_id, StageSlot::Planning, None)
                .as_deref(),
            Some("agy-1")
        );
        assert_eq!(
            hub.resolve_stage_agent_in_workspace(ws_id, StageSlot::Critic, None)
                .as_deref(),
            Some("agy-2")
        );
        assert_eq!(
            hub.resolve_stage_agent_in_workspace(ws_id, StageSlot::Implement, None)
                .as_deref(),
            Some("agy-3")
        );
        assert_eq!(
            hub.resolve_stage_agent_in_workspace(ws_id, StageSlot::Critic, Some("agy-2")),
            None
        );

        // 改绑 phase_tag 后即时生效，自由聊天 agy-2 不再被 Critic 路由命中
        hub.set_terminal_phase_tag_in_workspace(ws_id, "agy-2", None, true);
        hub.set_terminal_phase_tag_in_workspace(ws_id, "agy-3", Some("critic".to_string()), true);
        assert_eq!(
            hub.resolve_stage_agent_in_workspace(ws_id, StageSlot::Critic, None)
                .as_deref(),
            Some("agy-3")
        );

        // SpecStatus 应透出有效 stage_agent_routes 与完整 PeerInfo 字段
        let status_resp = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-1".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::SpecStatus,
        });
        assert!(status_resp.ok);
        let data = status_resp.data.unwrap();
        assert_eq!(
            data["stage_agent_routes"]["planning"]["provider_id"].as_str(),
            Some("claude")
        );
        assert_eq!(
            data["stage_agent_routes"]["planning"]["model"].as_str(),
            Some("claude-sonnet-4-6")
        );
        let peers = hub.list_peers(ws_id);
        let p3 = peers.iter().find(|p| p.agent_name == "agy-3").unwrap();
        assert_eq!(p3.provider_name, "Codex");
        assert_eq!(p3.model.as_deref(), Some("gpt-5"));
        assert_eq!(p3.phase_tag.as_deref(), Some("critic"));

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn saved_terminal_entry_persists_and_restores_model_and_phase_tag_without_cli_flag() {
        use arbiter_workspace::ProjectStore;

        let base = std::env::temp_dir().join(format!("arbiter-hub-saved-term-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let home = base.join("home");
        let proj_dir = base.join("proj");
        fs::create_dir_all(&proj_dir).unwrap();
        init_git_repo_for_hub_test(&proj_dir);

        let mut store = ProjectStore::load_from_home(&home).unwrap();
        let proj_id = store.register_or_refresh_project(&proj_dir).unwrap();
        store.ensure_default_workspaces();
        let ws_id = store
            .registry
            .workspaces
            .iter()
            .find(|w| w.project_id == proj_id)
            .unwrap()
            .id;

        let hub = SwarmHub::new(home.clone(), base.join("bin"));
        hub.attach_project_store(Arc::new(Mutex::new(store)));

        // 旧格式 terminals.json（缺少 model/phase_tag）向后兼容反序列化
        let ws_dir = home.join("workspaces").join(ws_id.to_string());
        fs::create_dir_all(&ws_dir).unwrap();
        fs::write(
            ws_dir.join("terminals.json"),
            r#"[{"agent_name":"legacy-1","provider_id":"codex","role":"coder"}]"#,
        )
        .unwrap();
        let legacy_loaded = hub.load_saved_terminals(ws_id);
        assert_eq!(legacy_loaded.len(), 1);
        assert_eq!(legacy_loaded[0].model, None);
        assert_eq!(legacy_loaded[0].phase_tag, None);
        assert_eq!(legacy_loaded[0].created_at_unix, 0);

        // 测试不走 UI 的自动恢复，直接标记后新终端整表覆盖，否则旧条目会与新终端合并保留
        hub.mark_workspace_restored(ws_id);

        // 启动带显式 model 与 phase_tag 的终端，验证落盘到 terminals.json
        let provider: CliProvider = serde_json::from_value(serde_json::json!({
            "id": "dummy-sleep",
            "name": "Dummy CLI",
            "bin": "sleep",
            "default_args": ["300"],
            "model_flag": "--model"
        }))
        .unwrap();
        let spawned = hub
            .spawn_terminal_with_stage(
                ws_id,
                "agy-5".to_string(),
                "coder".to_string(),
                &provider,
                false,
                None,
                80,
                24,
                Some("custom-model-x".to_string()),
                Some("critic".to_string()),
            )
            .unwrap();
        assert_eq!(spawned.provider_name, "Dummy CLI");
        assert_eq!(spawned.model.as_deref(), Some("custom-model-x"));
        assert_eq!(spawned.phase_tag().as_deref(), Some("critic"));

        let saved_raw = fs::read_to_string(ws_dir.join("terminals.json")).unwrap();
        let saved_list: Vec<SavedTerminalEntry> = serde_json::from_str(&saved_raw).unwrap();
        assert_eq!(saved_list.len(), 1);
        assert_eq!(saved_list[0].model.as_deref(), Some("custom-model-x"));
        assert_eq!(saved_list[0].phase_tag.as_deref(), Some("critic"));
        assert!(spawned.created_at_unix > 0);
        assert_eq!(saved_list[0].created_at_unix, spawned.created_at_unix);

        // 模拟应用重启：关闭原 Hub 后新建 Hub，读取 terminals.json 并恢复会话
        let mut entry_to_restore = saved_list[0].clone();
        entry_to_restore.created_at_unix = 12345;
        hub.shutdown_all();

        let hub2 = SwarmHub::new(home.clone(), base.join("bin"));
        let store2 = ProjectStore::load_from_home(&home).unwrap();
        hub2.attach_project_store(Arc::new(Mutex::new(store2)));

        // 验证恢复时构造的 launch 命令传 None 不注入 --model
        let launch_check = arbiter_plugin::build_launch_command_with_model(
            &provider,
            &entry_to_restore.agent_name,
            &[],
            &ws_dir.join("session-configs"),
            false,
            entry_to_restore.session_id.as_deref(),
            None,
            &WorkspacePromptContext::default(),
            None,
        )
        .unwrap();
        assert!(!launch_check.args.iter().any(|a| a == "--model"));

        let restored = hub2
            .restore_saved_terminal(ws_id, &entry_to_restore, &provider, 80, 24)
            .unwrap();
        assert_eq!(restored.provider_name, "Dummy CLI");
        assert_eq!(restored.model.as_deref(), Some("custom-model-x"));
        assert_eq!(restored.phase_tag().as_deref(), Some("critic"));
        assert_eq!(restored.created_at_unix, 12345);

        hub2.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn pending_message_snapshots_sender_header_and_timeline_backward_compat() {
        let base = std::env::temp_dir().join(format!("arbiter-hub-msg-snap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let hub = SwarmHub::new(base.join("home"), base.join("bin"));
        let ws_id = Uuid::new_v4();

        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.entry(ws_id).or_default();
            let sender = spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "agy-6",
                "lead",
                "claude",
                "Claude Code",
                Some("claude-sonnet-4-6"),
                Some("planning"),
                Some("增量重算"),
            );
            let target = spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "agy-7",
                "reviewer",
                "codex",
                "Codex",
                Some("gpt-5"),
                Some("critic"),
                Some("方案挑刺"),
            );
            // 目标设为 Busy，触发入队
            target.set_explicit_state(AgentState::Busy);
            ws.terminals.push(sender);
            ws.terminals.push(target);
        }

        // 1. 发送方 @agy-6 向忙碌的 @agy-7 发送消息 -> 入队并收到携带可读标题/Provider/模型的回执
        let send_resp = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-6".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::Send {
                target: "@agy-7".to_string(),
                message: "请核验方案".to_string(),
            },
        });
        assert!(send_resp.ok);
        assert!(send_resp.message.contains("方案挑刺"));
        assert!(send_resp.message.contains("@agy-7"));
        assert!(send_resp.message.contains("Codex/gpt-5"));

        // 校验入队快照与 queued 时间线标签
        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            let q = ws.inboxes.get("agy-7").unwrap();
            assert_eq!(q.len(), 1);
            assert_eq!(
                q[0].from_header,
                "[来自 增量重算 (@agy-6 · Claude Code/claude-sonnet-4-6)]:"
            );
            assert_eq!(q[0].from_label.as_deref(), Some("增量重算 (@agy-6)"));
            let ev = ws.timeline.last().unwrap();
            assert_eq!(ev.kind, "queued");
            assert_eq!(ev.from_label.as_deref(), Some("增量重算 (@agy-6)"));
            assert_eq!(ev.to_label.as_deref(), Some("方案挑刺 (@agy-7)"));
        }

        // 2. 发送方 @agy-6 提前退出并从工作区移除
        assert!(hub.close_terminal(ws_id, "agy-6"));

        // 3. 目标 @agy-7 出队：即使发送方已退出，仍用快照补写带 from_label/to_label 的 delivered 事件
        // flush 只置强制标记，实际投递由调度线程异步完成
        let flushed = hub.flush_pending_cooldown(ws_id, "agy-7").unwrap();
        assert_eq!(flushed, 1);
        let mut delivered = None;
        for _ in 0..40 {
            thread::sleep(Duration::from_millis(100));
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            if let Some(ev) = ws.timeline.iter().rev().find(|e| e.kind == "delivered" && e.to == "agy-7") {
                delivered = Some(ev.clone());
                break;
            }
        }
        let ev = delivered.expect("调度线程应写出 delivered 事件");
        assert_eq!(ev.from, "agy-6");
        assert_eq!(ev.to, "agy-7");
        assert_eq!(ev.from_label.as_deref(), Some("增量重算 (@agy-6)"));
        assert_eq!(ev.to_label.as_deref(), Some("方案挑刺 (@agy-7)"));

        // 4. 历史无 from_label / to_label 的 TimelineEvent JSONL 反序列化平滑兼容
        let legacy_json = r#"{"timestamp":100,"workspace_id":"00000000-0000-0000-0000-000000000001","from":"agy-1","to":"agy-2","kind":"delivered","summary":"hi"}"#;
        let parsed: TimelineEvent = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(parsed.from, "agy-1");
        assert_eq!(parsed.to, "agy-2");
        assert_eq!(parsed.from_label, None);
        assert_eq!(parsed.to_label, None);

        // 5. 挑刺指令应注入真实规划终端标识而非 @规划终端 占位符（无规划终端时提示 arbiter-ctl peers）
        let spec_root = base.join("spec_root");
        fs::create_dir_all(spec_root.join("openspec/changes/demo-critic")).unwrap();
        hub.set_workspace_flow_config(
            ws_id,
            WorkspaceFlowConfig {
                mode: FlowMode::SpecDriven,
                spec_root: Some(spec_root),
                active_change: Some("demo-critic".to_string()),
                ..Default::default()
            },
        );
        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            ws.terminals
                .iter()
                .find(|t| t.agent_name == "agy-7")
                .unwrap()
                .set_explicit_state(AgentState::Starting);
        }
        let critic_target = hub
            .flow_dispatch_design_critic(ws_id, "user", None)
            .unwrap();
        assert_eq!(critic_target, "agy-7");
        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            let msg = &ws.inboxes.get("agy-7").unwrap()[0].content;
            assert!(!msg.contains("@规划终端"));
            assert!(!msg.contains("arbiter-ctl peers"));
            assert!(!msg.contains("arbiter-ctl spec decision"));
            assert!(msg.contains("arbiter-ctl spec critic pass|block"));
        }

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    fn bug_test_hub(tag: &str) -> (Arc<SwarmHub>, Uuid, PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("arbiter-bug-{tag}-{}", Uuid::new_v4()));
        let spec_root = base.join("spec_root");
        let chg_dir = spec_root.join("openspec").join("changes").join("demo-bug");
        fs::create_dir_all(&chg_dir).unwrap();
        fs::write(chg_dir.join("proposal.md"), "# Demo\n\n## Why\n正文\n").unwrap();
        fs::write(
            chg_dir.join("tasks.md"),
            "# Tasks\n\n## Group 1\n\n- [x] 1.1 已完成任务\n\n## 收尾\n\n- [ ] 9.1 收尾\n",
        )
        .unwrap();
        fs::write(
            chg_dir.join("test-plan.md"),
            "# Test\n\n## 3. Bug 回归用例（测试反馈）\n\n| 用例编号 | 关联 Bug |\n| --- | --- |\n\n## 4. 其他\n\n内容\n",
        )
        .unwrap();
        let hub = SwarmHub::new(base.join("home"), base.join("bin"));
        let ws_id = Uuid::new_v4();
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.entry(ws_id).or_default();
            let cfg = WorkspaceFlowConfig {
                mode: FlowMode::SpecDriven,
                spec_root: Some(spec_root),
                active_change: Some("demo-bug".to_string()),
                ..Default::default()
            };
            ws.flow_config = Some(cfg.clone());
            hub.save_flow_config_disk(ws_id, &cfg);
        }
        (hub, ws_id, base, chg_dir)
    }

    fn seed_committed_critic_dispatch(hub: &SwarmHub, ws_id: Uuid, agent_name: &str) {
        let mut map = hub.workspaces.lock().unwrap();
        let ws = map.entry(ws_id).or_default();
        let mut cfg = SwarmHub::ensure_flow_config_locked(&hub.arbiter_home, ws_id, ws);
        let skey = active_overlay_key(&cfg);
        let bind_gen = cfg.flow_bind_gen.max(ws.flow_bind_gen);
        let dispatch_id = cfg.next_critic_dispatch_id.max(1);
        cfg.next_critic_dispatch_id = dispatch_id.saturating_add(1);
        ws.flow_config = Some(cfg.clone());
        hub.save_flow_config_disk(ws_id, &cfg);
        let overlay = SwarmHub::ensure_overlay_locked(&hub.arbiter_home, ws_id, ws, &skey);
        let proposal_version = crate::flow::critic_version(overlay);
        let design_revision = overlay.design_revision;
        overlay.active_critic_dispatch = Some(PersistedCriticDispatch {
            dispatch_id,
            change_key: skey.clone(),
            proposal_version,
            design_revision,
            bind_gen,
            agent_name: agent_name.to_string(),
            state: CriticDispatchState::Committed,
            require_explicit_dispatch_id: false,
        });
        let snap = overlay.clone();
        SwarmHub::save_overlay_disk(&hub.arbiter_home, ws_id, &skey, &snap);
    }

    #[test]
    fn legacy_overlay_and_ipc_deserialize_without_new_fields() {
        let ov: FlowRuntimeOverlay = serde_json::from_str(r#"{"next_scratch_id":3}"#).unwrap();
        assert_eq!(ov.next_bug_id, 1);
        assert!(ov.bugs.is_empty());
        assert!(ov.design_critic_verdict.is_none());
        assert!(ov.design_critic_dispatched_version.is_none());
        assert!(ov.validate_snapshot.is_none());
        let req: IpcRequest = serde_json::from_str(r#"{"cmd":"task_add","title":"x"}"#).unwrap();
        assert!(matches!(req, IpcRequest::TaskAdd { bug_id: None, .. }));

        let mut task = serde_json::to_value(mk_flow_task("1.1", "旧版审查")).unwrap();
        task["active_review_dispatch_id"] = serde_json::json!(42);
        let task: FlowTask = serde_json::from_value(task).unwrap();
        assert_eq!(task.active_review_dispatch_id.as_deref(), Some("42"));
        let inbox: PersistedWorkspaceInbox = serde_json::from_str(
            r#"{"inboxes":{"reviewer":[{"delivery_meta":{"CodeReview":{"dispatch_id":42}}},{"content":"普通消息"}]}}"#,
        ).unwrap();
        assert_eq!(inbox.inboxes["reviewer"][1].content, "普通消息");
    }

    #[test]
    fn critic_verdict_pass_block_and_validate_snapshot_roundtrip() {
        let (hub, ws_id, base, _chg) = bug_test_hub("critic");
        seed_committed_critic_dispatch(&hub, ws_id, "agy-2");
        let v = hub
            .flow_critic_verdict(ws_id, CriticOutcome::Pass, "无阻塞".to_string(), "agy-2")
            .unwrap();
        assert_eq!(v.version, 1);
        let ov = hub.flow_get_overlay(ws_id);
        assert_eq!(ov.design_critic_reviewed_version, Some(1));
        assert_eq!(ov.design_critic_verdict.as_ref().unwrap().outcome, CriticOutcome::Pass);
        seed_committed_critic_dispatch(&hub, ws_id, "agy-2");
        hub.flow_critic_verdict(ws_id, CriticOutcome::Block, "有漏洞".to_string(), "agy-2")
            .unwrap();
        let ov = hub.flow_get_overlay(ws_id);
        assert_eq!(ov.design_critic_reviewed_version, None);
        assert_eq!(ov.design_critic_verdict.as_ref().unwrap().outcome, CriticOutcome::Block);

        hub.set_validate_snapshot(ws_id, true, "ok".to_string(), 42, None, "ui")
            .unwrap();
        let ov = hub.flow_get_overlay(ws_id);
        let snap = ov.validate_snapshot.unwrap();
        assert!(snap.ok);
        assert_eq!(snap.fingerprint, 42);
        assert_eq!(snap.docs_sha256, None);
        assert_eq!(snap.source, "ui");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn bug_impl_flow_appends_fix_task_and_approve_closes_with_regression_case() {
        let (hub, ws_id, base, chg) = bug_test_hub("impl");
        hub.refresh_flow_from_tasks_file(ws_id);
        let bug = hub
            .flow_bug_add(
                ws_id,
                "按钮无响应".to_string(),
                BugSeverity::P1,
                Some("1.1".to_string()),
                "复现步骤".to_string(),
                Vec::new(),
                "tester",
            )
            .unwrap();
        assert_eq!(bug.id, 1);
        assert!(chg.join("bugs/BUG-1.md").is_file());
        let (bugs, tasks) = hub.flow_bugs(ws_id);
        assert_eq!(bug_stage(&bugs[0], &tasks), "待归因");

        // AI 建议不确认，仍待归因且不生成任务
        let b = hub
            .flow_bug_triage(ws_id, 1, BugKind::Impl, "实现问题".to_string(), "agy-1", false)
            .unwrap();
        assert!(!b.triage.as_ref().unwrap().confirmed);
        assert!(b.fix_task_key.is_none());

        // 用户确认 impl：在「Bug 修复（测试反馈）」分组末尾追加修复任务并回填 fix_task_key
        let b = hub
            .flow_bug_triage(ws_id, 1, BugKind::Impl, String::new(), "user", true)
            .unwrap();
        let key = b.fix_task_key.clone().expect("应回填 fix_task_key");
        let md = fs::read_to_string(chg.join("tasks.md")).unwrap();
        assert!(md.contains("## Bug 修复（测试反馈）"));
        assert!(md.contains("[Bug][P1] 修复 BUG-1：按钮无响应（关联 #1.1）"));
        assert!(md.contains("- [x] 1.1 已完成任务"), "已完成任务勾选保持不变");
        // 确认后 AI 不能覆盖
        assert!(
            hub.flow_bug_triage(ws_id, 1, BugKind::Design, "x".to_string(), "agy-1", false)
                .is_err()
        );

        let (bugs, tasks) = hub.flow_bugs(ws_id);
        assert_eq!(bug_stage(&bugs[0], &tasks), "修复中");

        // 任务进入 Review => 待验证
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            let ov = ws.flow_overlays.values_mut().next().unwrap();
            ov.tasks.iter_mut().find(|t| t.key == key).unwrap().status = SwarmTaskStatus::Review;
        }
        let (bugs, tasks) = hub.flow_bugs(ws_id);
        assert_eq!(bug_stage(&bugs[0], &tasks), "待验证");

        hub.flow_approve_task(ws_id, &key, "tester", None).unwrap();
        let (bugs, tasks) = hub.flow_bugs(ws_id);
        assert_eq!(bug_stage(&bugs[0], &tasks), "已关闭");
        assert_eq!(bugs[0].close_reason.as_deref(), Some("验证通过"));
        let plan = fs::read_to_string(chg.join("test-plan.md")).unwrap();
        let case_pos = plan.find("TC-BUG-1").expect("应追加回归用例");
        assert!(case_pos < plan.find("## 4. 其他").unwrap(), "回归用例应在第 3 节内");
        let doc = fs::read_to_string(chg.join("bugs/BUG-1.md")).unwrap();
        assert!(doc.contains("triage_confirmed") && doc.contains("closed"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn bug_invalid_requires_reason_and_design_flow_revision_pending_cycle() {
        let (hub, ws_id, base, _chg) = bug_test_hub("design");
        for t in ["缺陷A", "缺陷B", "缺陷C"] {
            hub.flow_bug_add(ws_id, t.to_string(), BugSeverity::P2, None, String::new(), Vec::new(), "tester")
                .unwrap();
        }
        // invalid 必填原因
        assert!(
            hub.flow_bug_triage(ws_id, 1, BugKind::Invalid, "  ".to_string(), "user", true)
                .is_err()
        );
        let b = hub
            .flow_bug_triage(ws_id, 1, BugKind::Invalid, "符合预期".to_string(), "user", true)
            .unwrap();
        assert!(b.closed_at.is_some());
        assert_eq!(b.close_reason.as_deref(), Some("符合预期"));

        // design：revision_pending，stage=修订中
        hub.flow_bug_triage(ws_id, 2, BugKind::Design, "方案缺陷".to_string(), "user", true).unwrap();
        // escalate：直接 design + confirmed + revision_pending
        let e = hub.flow_bug_escalate(ws_id, 3, "无法按方案实现".to_string(), "agy-1").unwrap();
        assert!(e.revision_pending && e.triage.as_ref().unwrap().confirmed);
        let (bugs, tasks) = hub.flow_bugs(ws_id);
        assert_eq!(bug_stage(&bugs[1], &tasks), "修订中");
        assert_eq!(bug_stage(&bugs[2], &tasks), "修订中");

        // 修订派发：清除 verdict/reviewed_version，写 revision_dispatched_at（同轮合并）
        seed_committed_critic_dispatch(&hub, ws_id, "agy-2");
        hub.flow_critic_verdict(ws_id, CriticOutcome::Pass, String::new(), "agy-2").unwrap();
        let ids = hub.flow_record_revision_dispatch(ws_id, BugKind::Design, "user").unwrap();
        assert_eq!(ids, vec![2, 3]);
        let ov = hub.flow_get_overlay(ws_id);
        assert!(ov.design_critic_verdict.is_none());
        assert!(ov.design_critic_reviewed_version.is_none());
        assert!(ov.bugs.iter().filter(|b| b.id >= 2).all(|b| b.revision_dispatched_at.is_some()));

        // sync-design 清除 revision_pending
        hub.flow_sync_design_from_disk(ws_id, "agy-1").unwrap();
        let (bugs, tasks) = hub.flow_bugs(ws_id);
        assert!(bugs[1..].iter().all(|b| !b.revision_pending));
        assert_eq!(bug_stage(&bugs[1], &tasks), "修复中");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn dispatch_refuses_task_of_unconfirmed_or_revising_bug() {
        let (hub, ws_id, base, _chg) = bug_test_hub("dispatch");
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.entry(ws_id).or_default();
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "agy-1",
                "coder",
                "dummy",
                "Dummy",
                None,
                Some("implement"),
                None,
            ));
        }
        hub.flow_bug_add(ws_id, "缺陷".to_string(), BugSeverity::P2, None, String::new(), Vec::new(), "tester")
            .unwrap();
        hub.flow_bug_triage(ws_id, 1, BugKind::Design, "方案".to_string(), "user", true).unwrap();
        let t = hub
            .flow_add_task_with_bug(ws_id, None, "[Bug][P2] 修复 BUG-1".to_string(), None, None, Vec::new(), "agy-2", Some(1))
            .unwrap();
        assert_eq!(hub.flow_bugs(ws_id).0[0].fix_task_key.as_deref(), Some(t.key.as_str()));
        // 模拟归因被撤回：待归因同样拒绝
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ov = map.get_mut(&ws_id).unwrap().flow_overlays.values_mut().next().unwrap();
            ov.bugs[0].triage.as_mut().unwrap().confirmed = false;
        }
        let err = hub.flow_dispatch_task(ws_id, &t.key, "user", None).unwrap_err();
        assert!(format!("{err:#}").contains("待归因"), "{err:#}");
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ov = map.get_mut(&ws_id).unwrap().flow_overlays.values_mut().next().unwrap();
            ov.bugs[0].triage.as_mut().unwrap().confirmed = true;
        }
        let err = hub.flow_dispatch_task(ws_id, &t.key, "user", None).unwrap_err();
        assert!(format!("{err:#}").contains("修订中"), "{err:#}");

        // 方案修订同步后可派发
        hub.flow_record_revision_dispatch(ws_id, BugKind::Design, "user").unwrap();
        hub.flow_sync_design_from_disk(ws_id, "agy-1").unwrap();
        assert!(hub.flow_dispatch_task(ws_id, &t.key, "user", None).is_ok());
        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn bug_add_doc_write_failure_does_not_create_overlay_record() {
        let (hub, ws_id, base, chg) = bug_test_hub("docfail");
        fs::write(chg.join("bugs"), "占位文件，使 bugs/ 目录创建失败").unwrap();
        let res = hub.flow_bug_add(ws_id, "缺陷".to_string(), BugSeverity::P2, None, String::new(), Vec::new(), "tester");
        assert!(res.is_err());
        let ov = hub.flow_get_overlay(ws_id);
        assert!(ov.bugs.is_empty());
        assert_eq!(ov.next_bug_id, 1);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn critic_dispatch_records_dispatched_version_and_report_clause() {
        let (hub, ws_id, base, _chg) = bug_test_hub("critic-dispatch");
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.entry(ws_id).or_default();
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "agy-7",
                "reviewer",
                "dummy",
                "Dummy",
                None,
                None,
                None,
            ));
            ws.terminals[0].set_explicit_state(AgentState::Starting);
        }
        hub.flow_dispatch_design_critic(ws_id, "user", Some("agy-7")).unwrap();
        assert_eq!(hub.flow_get_overlay(ws_id).design_critic_dispatched_version, Some(1));
        {
            let map = hub.workspaces.lock().unwrap();
            let msg = &map.get(&ws_id).unwrap().inboxes.get("agy-7").unwrap()[0].content;
            assert!(msg.contains("arbiter-ctl spec critic pass"));
        }
        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn bug_gate_covers_claim_and_parallel_and_rejects_duplicate_or_unconfirmed_fix_task() {
        let (hub, ws_id, base, chg) = bug_test_hub("gate");
        hub.flow_bug_add(ws_id, "缺陷".to_string(), BugSeverity::P2, None, String::new(), Vec::new(), "tester")
            .unwrap();
        // 未确认归因：不允许建修复任务
        assert!(
            hub.flow_add_task_with_bug(ws_id, None, "[Bug] x".to_string(), None, None, Vec::new(), "agy-2", Some(1))
                .is_err()
        );
        hub.flow_bug_triage(ws_id, 1, BugKind::Requirement, "需求".to_string(), "user", true).unwrap();
        let t = hub
            .flow_add_task_with_bug(ws_id, None, "[Bug][P2] 修复 BUG-1".to_string(), None, None, Vec::new(), "agy-2", Some(1))
            .unwrap();
        // 已有 fix_task_key：拒绝重复
        assert!(
            hub.flow_add_task_with_bug(ws_id, None, "[Bug] dup".to_string(), None, None, Vec::new(), "agy-2", Some(1))
                .is_err()
        );
        // 待分流（未选路径）：认领与并行派发均被拒绝，且无差别 revision_dispatch 不误伤
        let err_triage = hub.flow_claim_task(ws_id, &t.key, "agy-1").unwrap_err();
        assert!(format!("{err_triage:#}").contains("待分流"), "{err_triage:#}");
        assert!(
            hub.flow_record_revision_dispatch(ws_id, BugKind::Requirement, "user")
                .unwrap()
                .is_empty()
        );

        // 切至站内需求修订（LocalAmending）后进入「修订中」：认领与并行派发均被拒绝
        hub.flow_mark_bug_req_path(
            ws_id,
            1,
            BugReqChangeSource::DeveloperAmend,
            BugReqChangeStatus::LocalAmending,
            None,
        )
        .unwrap();
        let err = hub.flow_claim_task(ws_id, &t.key, "agy-1").unwrap_err();
        assert!(format!("{err:#}").contains("修订中"), "{err:#}");
        let done = hub
            .flow_mark_parallel_tasks_doing(ws_id, &[t.key.clone()], "agy-1")
            .unwrap();
        assert!(done.is_empty());

        // requirement 修订派发 + sync-design 后清除 revision_pending，可认领
        let ids = hub.flow_record_revision_dispatch(ws_id, BugKind::Requirement, "user").unwrap();
        assert_eq!(ids, vec![1]);
        hub.flow_sync_design_from_disk(ws_id, "agy-1").unwrap();
        let b1 = &hub.flow_bugs(ws_id).0[0];
        assert!(!b1.revision_pending);
        assert_eq!(b1.req_change_status, Some(BugReqChangeStatus::ProposalSynced));
        assert!(hub.flow_claim_task(ws_id, &t.key, "agy-1").is_ok());

        // 文档写入失败：归因与修订派发不留半成品
        hub.flow_bug_add(ws_id, "缺陷2".to_string(), BugSeverity::P2, None, String::new(), Vec::new(), "tester")
            .unwrap();
        let doc2 = chg.join("bugs/BUG-2.md");
        fs::remove_file(&doc2).unwrap();
        fs::create_dir(&doc2).unwrap();
        assert!(
            hub.flow_bug_triage(ws_id, 2, BugKind::Design, "方案".to_string(), "user", true)
                .is_err()
        );
        let b2 = hub.flow_bugs(ws_id).0.into_iter().find(|b| b.id == 2).unwrap();
        assert!(b2.triage.is_none() && !b2.revision_pending);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn spec_bug_link_proposal_validation_and_all_modes() {
        let (hub, ws_id, base, chg) = bug_test_hub("link-proposal");
        // 先建立 v1 基线与 1 条 amendment
        hub.flow_sync_design_from_disk(ws_id, "planner").unwrap();
        hub.flow_amend_requirement_ex(ws_id, "补充异常流程".to_string(), "user", true, Some(2))
            .unwrap();

        // BUG-1: 未确认归因；BUG-2: 归因为 Impl；BUG-3: 归因为 Invalid(已关闭)；BUG-4/5/6: Requirement
        for title in ["未归因", "实现缺陷", "无效缺陷", "外部更新", "同步关联", "吸收关闭"] {
            hub.flow_bug_add(
                ws_id,
                title.to_string(),
                BugSeverity::P2,
                None,
                String::new(),
                Vec::new(),
                "tester",
            )
            .unwrap();
        }
        hub.flow_bug_triage(ws_id, 2, BugKind::Impl, "实现问题".to_string(), "user", true)
            .unwrap();
        hub.flow_bug_triage(ws_id, 3, BugKind::Invalid, "误报".to_string(), "user", true)
            .unwrap();
        for id in [4, 5, 6] {
            hub.flow_bug_triage(ws_id, id, BugKind::Requirement, "需改需求".to_string(), "user", true)
                .unwrap();
        }

        let send_link = |id: u32,
                         external_note: Option<&str>,
                         sync: bool,
                         absorbed_reason: Option<&str>| {
            hub.handle_ipc(IpcRequestEnvelope {
                workspace_id: ws_id,
                from_agent: "agy-1".to_string(),
                auth_token: String::new(),
                caller_token: String::new(),
                client_flavor: None,
                request: IpcRequest::SpecBugLinkProposal {
                    id,
                    external_note: external_note.map(str::to_string),
                    sync,
                    absorbed_reason: absorbed_reason.map(str::to_string),
                },
            })
        };

        // 1. 拒绝未确认归因、非 Requirement、已关闭、不存在的 Bug
        assert!(!send_link(1, None, true, None).ok);
        assert!(!send_link(2, None, true, None).ok);
        assert!(!send_link(3, None, true, None).ok);
        assert!(!send_link(99, None, true, None).ok);

        // 2. 拒绝全空或互斥冲突
        assert!(!send_link(4, None, false, None).ok);
        assert!(!send_link(4, Some("   "), false, None).ok);
        assert!(!send_link(4, Some("ext"), true, None).ok);
        assert!(!send_link(4, Some("ext"), false, Some("abs")).ok);
        assert!(!send_link(4, None, true, Some("abs")).ok);

        // 3. 合法 --external
        let r_ext = send_link(4, Some("产品经理在总仓更新"), false, None);
        assert!(r_ext.ok, "{}", r_ext.message);
        let d_ext = r_ext.data.unwrap();
        assert_eq!(d_ext["id"], 4);
        assert_eq!(d_ext["stage"], "等产品改需求");
        assert_eq!(d_ext["req_change_source"], "external_pm_update");
        assert_eq!(d_ext["req_change_status"], "external_pending");
        assert!(d_ext["linked_proposal_version"].is_null());

        // 4. 合法 --sync
        let r_sync = send_link(5, None, true, None);
        assert!(r_sync.ok, "{}", r_sync.message);
        let d_sync = r_sync.data.unwrap();
        assert_eq!(d_sync["id"], 5);
        assert_eq!(d_sync["stage"], "修订中");
        assert_eq!(d_sync["req_change_status"], "proposal_synced");
        assert_eq!(d_sync["linked_proposal_version"], 2);
        let b5 = hub.flow_bugs(ws_id).0.into_iter().find(|b| b.id == 5).unwrap();
        assert_eq!(b5.linked_amendment_rev, Some(1));
        assert!(fs::read_to_string(chg.join("bugs/BUG-5.md"))
            .unwrap()
            .contains("proposal_synced"));

        // 5. 合法 --absorbed
        let r_abs = send_link(6, None, false, Some("新提案已吸收该场景"));
        assert!(r_abs.ok, "{}", r_abs.message);
        let d_abs = r_abs.data.unwrap();
        assert_eq!(d_abs["id"], 6);
        assert_eq!(d_abs["stage"], "已关闭");
        let b6 = hub.flow_bugs(ws_id).0.into_iter().find(|b| b.id == 6).unwrap();
        assert!(b6.closed_at.is_some());
        assert!(!b6.revision_pending);
        assert_eq!(b6.close_reason.as_deref(), Some("新提案已吸收该场景"));
        assert!(fs::read_to_string(chg.join("bugs/BUG-6.md"))
            .unwrap()
            .contains("closed_absorbed"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sync_design_tracks_design_revision_clears_critic_and_advances_only_bound_bugs() {
        let (hub, ws_id, base, chg) = bug_test_hub("design-rev");
        fs::write(chg.join("design.md"), "# Design v1\n").unwrap();

        // 首次同步：design_revision = 1, tasks_synced_design_rev = 1
        hub.flow_sync_design_from_disk(ws_id, "planner").unwrap();
        let ov1 = hub.flow_get_overlay(ws_id);
        assert_eq!(ov1.design_revision, 1);
        assert_eq!(ov1.tasks_synced_design_rev, 1);
        assert!(ov1.design_docs_sha256.is_some());

        // 记录挑刺审查通过与校验快照
        seed_committed_critic_dispatch(&hub, ws_id, "agy-2");
        hub.flow_critic_verdict(ws_id, CriticOutcome::Pass, "ok".to_string(), "agy-2")
            .unwrap();
        hub.set_validate_snapshot(ws_id, true, "ok".to_string(), 999, None, "ui")
            .unwrap();
        let ov_c = hub.flow_get_overlay(ws_id);
        assert_eq!(ov_c.design_critic_reviewed_version, Some(1));
        assert_eq!(ov_c.design_critic_reviewed_design_rev, Some(1));
        assert_eq!(ov_c.design_critic_verdict.as_ref().unwrap().design_revision, 1);

        // SpecStatus 应透出 design_revision 与 tasks_synced_design_rev
        let st_resp = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-1".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::SpecStatus,
        });
        assert!(st_resp.ok);
        let st_data = st_resp.data.unwrap();
        assert_eq!(st_data["design_revision"], 1);
        assert_eq!(st_data["tasks_synced_design_rev"], 1);

        // 构造 4 个 Bug：
        // 1: 待分流 (Requirement, req_change_status=None) -> 绝不能被同步清除
        // 2: ExternalPending (Requirement) -> 绝不能被同步清除
        // 3: 绑定 source_bug_ids 的 LocalAmending (Requirement) -> 应被精准推进为 ProposalSynced 且 revision_pending=false
        // 4: Design 类且已派发修订 -> 应被清除 revision_pending
        for title in ["待分流Bug", "外部等改Bug", "站内绑定Bug", "方案缺陷Bug"] {
            hub.flow_bug_add(
                ws_id,
                title.to_string(),
                BugSeverity::P2,
                None,
                String::new(),
                Vec::new(),
                "tester",
            )
            .unwrap();
        }
        for id in [1, 2, 3] {
            hub.flow_bug_triage(ws_id, id, BugKind::Requirement, "需求".to_string(), "user", true)
                .unwrap();
        }
        hub.flow_bug_triage(ws_id, 4, BugKind::Design, "方案".to_string(), "user", true)
            .unwrap();
        hub.flow_mark_bug_req_path(
            ws_id,
            2,
            BugReqChangeSource::ExternalPmUpdate,
            BugReqChangeStatus::ExternalPending,
            Some("等产品改"),
        )
        .unwrap();
        let amend_rev = hub
            .flow_amend_requirement_ex(ws_id, "围绕 BUG-3 修订需求".to_string(), "user", true, Some(2))
            .unwrap();
        let bound = hub
            .flow_bind_amend_source_bugs(ws_id, &[3], 2, amend_rev)
            .unwrap();
        assert_eq!(bound, vec![3]);
        assert_eq!(
            hub.flow_record_revision_dispatch_for_bugs(ws_id, &[4], "user")
                .unwrap(),
            1
        );

        // 仅改 proposal.md 与 bugs/ 不应递增 design_revision（先只改 proposal.md）
        fs::write(chg.join("proposal.md"), "# Demo\n\n## Why\n更新需求\n").unwrap();
        hub.flow_sync_design_from_disk(ws_id, "planner").unwrap();
        let ov_no_design_change = hub.flow_get_overlay(ws_id);
        assert_eq!(ov_no_design_change.design_revision, 1);

        // 改动 design.md 后再次 sync-design：design_revision 递增，双版本 reviewed 清除，validate_snapshot 过期
        fs::write(chg.join("design.md"), "# Design v2\n新增设计\n").unwrap();
        hub.flow_sync_design_from_disk(ws_id, "planner").unwrap();
        let ov2 = hub.flow_get_overlay(ws_id);
        assert_eq!(ov2.design_revision, 2);
        assert_eq!(ov2.tasks_synced_design_rev, 2);
        assert_eq!(ov2.design_critic_reviewed_version, None);
        assert_eq!(ov2.design_critic_reviewed_design_rev, None);
        assert_ne!(ov2.validate_snapshot.as_ref().unwrap().fingerprint, 999);

        let (bugs, _) = hub.flow_bugs(ws_id);
        assert!(bugs[0].revision_pending, "待分流 BUG-1 绝不能被误清");
        assert_eq!(bugs[0].req_change_status, None);
        assert!(bugs[1].revision_pending, "ExternalPending BUG-2 绝不能被误清");
        assert_eq!(
            bugs[1].req_change_status,
            Some(BugReqChangeStatus::ExternalPending)
        );
        assert!(!bugs[2].revision_pending, "绑定 source_bug_ids 的 BUG-3 应精准推进");
        assert_eq!(
            bugs[2].req_change_status,
            Some(BugReqChangeStatus::ProposalSynced)
        );
        assert!(!bugs[3].revision_pending, "已派发 Design BUG-4 应被推进");

        // delivery 记录写入 deliveries 与 stage_history(StageDeliver)
        hub.flow_record_delivery(
            ws_id,
            DeliveryRecord {
                id: "deliv-1".to_string(),
                timestamp: 1700000123,
                scope: "design".to_string(),
                proposal_version: 2,
                design_revision: 2,
                repo_name: "arbiter".to_string(),
                branch: "feat/demo".to_string(),
                commit_sha: Some("abc1234".to_string()),
                commit_subject: "docs(demo): 修订方案".to_string(),
                files: vec!["openspec/changes/demo-bug/design.md".to_string()],
                included_task_keys: Vec::new(),
                included_bug_ids: vec![3, 4],
                pushed: true,
            },
        )
        .unwrap();
        let ov3 = hub.flow_get_overlay(ws_id);
        assert_eq!(ov3.deliveries.len(), 1);
        assert!(
            ov3.stage_history
                .iter()
                .any(|e| e.kind == StageFlowKind::StageDeliver && e.stage == "design")
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn task_submit_reject_and_reopen_mark_passed_command_checks_stale() {
        let (hub, ws_id, base, _chg) = bug_test_hub("checks-stale");
        hub.refresh_flow_from_tasks_file(ws_id);

        let cmd_ck = hub
            .flow_add_check(
                ws_id,
                "cargo test".to_string(),
                FlowCheckKind::Command,
                None,
                "cargo test".to_string(),
                true,
            )
            .unwrap();
        let manual_ck = hub
            .flow_add_check(
                ws_id,
                "人工走查".to_string(),
                FlowCheckKind::Manual,
                None,
                String::new(),
                true,
            )
            .unwrap();

        let pass_both = || {
            hub.flow_set_check_result(
                ws_id,
                &cmd_ck.id,
                FlowCheckStatus::Passed,
                Some(0),
                "ok".to_string(),
            )
            .unwrap();
            hub.flow_set_check_result(
                ws_id,
                &manual_ck.id,
                FlowCheckStatus::Passed,
                Some(0),
                "ok".to_string(),
            )
            .unwrap();
        };

        // 1. submit 将 Passed Command 标 Stale，Manual 不受影响
        pass_both();
        hub.flow_submit_task(ws_id, "9.1", "agy-1", Some("完成".to_string()))
            .unwrap();
        let checks = hub.flow_checks(ws_id);
        assert_eq!(checks[0].status, FlowCheckStatus::Stale);
        assert_eq!(checks[1].status, FlowCheckStatus::Passed);

        // 2. reject 将 Passed Command 标 Stale
        pass_both();
        hub.flow_reject_task(ws_id, "9.1", "user", "补边界测试".to_string())
            .unwrap();
        let checks = hub.flow_checks(ws_id);
        assert_eq!(checks[0].status, FlowCheckStatus::Stale);
        assert_eq!(checks[1].status, FlowCheckStatus::Passed);

        // 3. reopen 将 Passed Command 标 Stale
        pass_both();
        hub.flow_reopen_task(ws_id, "1.1", "user", Some("重开验证".to_string()))
            .unwrap();
        let checks = hub.flow_checks(ws_id);
        assert_eq!(checks[0].status, FlowCheckStatus::Stale);
        assert_eq!(checks[1].status, FlowCheckStatus::Passed);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn flow_bump_design_revision_preserves_tasks_rev_verdict_and_sync_flag() {
        let (hub, ws_id, base, chg) = bug_test_hub("bump-rev");
        fs::write(chg.join("design.md"), "# Design v1\n").unwrap();
        hub.flow_sync_design_from_disk(ws_id, "planner").unwrap();

        seed_committed_critic_dispatch(&hub, ws_id, "agy-2");
        hub.flow_critic_verdict(ws_id, CriticOutcome::Pass, "pass ok".to_string(), "agy-2")
            .unwrap();
        hub.set_validate_snapshot(ws_id, true, "ok".to_string(), 777, None, "ui")
            .unwrap();
        hub.flow_set_design_sync_in_progress(ws_id, true).unwrap();

        let timeline_len_before = hub.timeline_events(ws_id).len();
        let next_rev = hub
            .flow_bump_design_revision(ws_id, Some("sha-design-v2"))
            .unwrap();
        assert_eq!(next_rev, 2);

        let ov = hub.flow_get_overlay(ws_id);
        assert_eq!(ov.design_revision, 2);
        assert_eq!(ov.tasks_synced_design_rev, 1);
        assert_eq!(ov.design_docs_sha256.as_deref(), Some("sha-design-v2"));
        assert_eq!(ov.design_critic_reviewed_version, None);
        assert_eq!(ov.design_critic_reviewed_design_rev, None);
        assert!(ov.design_critic_verdict.is_some());
        assert_eq!(ov.design_critic_verdict.as_ref().unwrap().outcome, CriticOutcome::Pass);
        assert!(ov.design_sync_in_progress);
        assert_ne!(ov.validate_snapshot.as_ref().unwrap().fingerprint, 777);
        assert_eq!(hub.timeline_events(ws_id).len(), timeline_len_before);

        let _ = fs::remove_dir_all(&base);
    }

    fn scratch_test_hub(
        tag: &str,
        tasks: Vec<FlowTask>,
        with_ai_terminal: bool,
    ) -> (Arc<SwarmHub>, Uuid, PathBuf) {
        let base = std::env::temp_dir().join(format!("arbiter-hub-{tag}-{}", Uuid::new_v4()));
        fs::create_dir_all(&base).unwrap();
        let hub = SwarmHub::new(base.join("home"), base.join("bin"));
        let ws_id = Uuid::new_v4();
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.entry(ws_id).or_default();
            if with_ai_terminal {
                let term = spawn_dummy_terminal_with_stage(
                    ws_id,
                    &base,
                    "agy-1",
                    "coder",
                    "codex",
                    "Codex",
                    None,
                    Some("implement"),
                    None,
                );
                term.set_explicit_state(AgentState::Starting);
                ws.terminals.push(term);
            }
            ws.flow_config = Some(WorkspaceFlowConfig {
                mode: FlowMode::Scratch,
                advance_mode: AdvanceMode::Auto,
                // 默认值已改为 true；这些用例按“默认关闭”语义编写，开启场景自行调用 flow_set_external_code_review
                external_code_review: false,
                ..Default::default()
            });
            ws.flow_overlays.insert(
                "_scratch".to_string(),
                FlowRuntimeOverlay {
                    next_scratch_id: 10,
                    tasks,
                    ..Default::default()
                },
            );
        }
        (hub, ws_id, base)
    }

    #[test]
    fn dispatch_group_and_parallel_doing_skip_manual_acceptance_tasks() {
        let t1 = mk_flow_task("1.1", "普通开发任务");
        let t2 = mk_flow_task("1.2", "[人工验收] 确认交互表现");
        let mut t3 = mk_flow_task("2.1", "整组验收项");
        t3.group = "2. [人工验收] 验收分组".to_string();
        let mut t4 = mk_flow_task("3.1", "并行开发项");
        t4.group = "3. Parallel".to_string();
        let mut t5 = mk_flow_task("3.2", "[人工验收] 并行人工项");
        t5.group = "3. Parallel".to_string();

        let (hub, ws_id, base) = scratch_test_hub("skip-manual", vec![t1, t2, t3, t4, t5], true);

        let dispatched = hub
            .flow_dispatch_group(ws_id, "1. Core", "agy-1", "user")
            .unwrap();
        assert_eq!(dispatched, 1);

        let only_manual_err = hub
            .flow_dispatch_group(ws_id, "2. [人工验收] 验收分组", "agy-1", "user")
            .unwrap_err();
        assert!(format!("{only_manual_err:#}").contains("暂无未阻塞的待办任务"));

        let parallel_done = hub
            .flow_mark_parallel_tasks_doing(
                ws_id,
                &["3.1".to_string(), "3.2".to_string()],
                "agy-1",
            )
            .unwrap();
        assert_eq!(parallel_done.len(), 1);
        assert_eq!(parallel_done[0].key, "3.1");

        let ov = hub.flow_get_overlay(ws_id);
        let find = |k: &str| ov.tasks.iter().find(|t| t.key == k).unwrap();
        assert_eq!(find("1.1").status, SwarmTaskStatus::Doing);
        assert_eq!(find("1.1").assignee.as_deref(), Some("agy-1"));
        assert_eq!(find("1.2").status, SwarmTaskStatus::Todo);
        assert_eq!(find("1.2").assignee, None);
        assert_eq!(find("2.1").status, SwarmTaskStatus::Todo);
        assert_eq!(find("3.1").status, SwarmTaskStatus::Doing);
        assert_eq!(find("3.1").assignee.as_deref(), Some("agy-1"));
        assert_eq!(find("3.2").status, SwarmTaskStatus::Todo);
        assert_eq!(find("3.2").assignee, None);

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn manual_complete_and_approve_filter_human_assignee_and_dispatch_to_ai() {
        let mut t1 = mk_flow_task("1.1", "人工完成原任务");
        t1.status = SwarmTaskStatus::Doing;
        t1.assignee = Some("user".to_string());
        let mut t2 = mk_flow_task("1.2", "预绑@user的后续任务");
        t2.assignee = Some("@user".to_string());
        let t3 = mk_flow_task("1.3", "[人工验收] 人工卡点");

        let (hub, ws_id, base) =
            scratch_test_hub("human-handoff-complete", vec![t1, t2, t3], true);

        let (done_t1, auto1) = hub
            .flow_manual_complete_task(ws_id, "1.1", "user", None)
            .unwrap();
        assert_eq!(done_t1.status, SwarmTaskStatus::Done);
        assert_eq!(auto1.as_deref(), Some("1.2"));

        let ov = hub.flow_get_overlay(ws_id);
        let t2_after = ov.tasks.iter().find(|t| t.key == "1.2").unwrap();
        assert_eq!(t2_after.status, SwarmTaskStatus::Doing);
        assert_eq!(t2_after.assignee.as_deref(), Some("agy-1"));

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);

        // 审批续派同样过滤原任务 @user 与后续预绑 human，回退派给在线 AI 终端
        let mut a1 = mk_flow_task("2.1", "待审批任务");
        a1.status = SwarmTaskStatus::Review;
        a1.assignee = Some("@user".to_string());
        let mut a2 = mk_flow_task("2.2", "预绑human的后续任务");
        a2.assignee = Some("human".to_string());

        let (hub2, ws_id2, base2) =
            scratch_test_hub("human-handoff-approve", vec![a1, a2], true);

        let (done_a1, auto2) = hub2
            .flow_approve_task(ws_id2, "2.1", "user", None)
            .unwrap();
        assert_eq!(done_a1.status, SwarmTaskStatus::Done);
        assert_eq!(auto2.as_deref(), Some("2.2"));

        let ov2 = hub2.flow_get_overlay(ws_id2);
        let a2_after = ov2.tasks.iter().find(|t| t.key == "2.2").unwrap();
        assert_eq!(a2_after.status, SwarmTaskStatus::Doing);
        assert_eq!(a2_after.assignee.as_deref(), Some("agy-1"));

        hub2.shutdown_all();
        let _ = fs::remove_dir_all(&base2);
    }

    #[test]
    fn mark_stop_hook_hint_skips_manual_acceptance_and_human_tasks() {
        let mut t1 = mk_flow_task("1.1", "AI 正常进行中任务");
        t1.status = SwarmTaskStatus::Doing;
        t1.assignee = Some("agy-1".to_string());

        let mut t2 = mk_flow_task("1.2", "[人工验收] 验收任务");
        t2.status = SwarmTaskStatus::Doing;
        t2.assignee = Some("agy-1".to_string());

        let mut t3 = mk_flow_task("1.3", "人类认领任务");
        t3.status = SwarmTaskStatus::Doing;
        t3.assignee = Some("user".to_string());

        let mut t4 = mk_flow_task("1.4", "人类@human认领任务");
        t4.status = SwarmTaskStatus::Doing;
        t4.assignee = Some("@human".to_string());

        let (hub, ws_id, base) =
            scratch_test_hub("stop-hint-skip", vec![t1, t2, t3, t4], false);

        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            assert!(!SwarmHub::mark_stop_hook_hint_locked(
                &hub.arbiter_home,
                ws_id,
                ws,
                "user",
            ));
            assert!(!SwarmHub::mark_stop_hook_hint_locked(
                &hub.arbiter_home,
                ws_id,
                ws,
                "@human",
            ));
            assert!(SwarmHub::mark_stop_hook_hint_locked(
                &hub.arbiter_home,
                ws_id,
                ws,
                "agy-1",
            ));
        }

        let ov = hub.flow_get_overlay(ws_id);
        let find = |k: &str| ov.tasks.iter().find(|t| t.key == k).unwrap();
        assert!(find("1.1").stop_hook_hint);
        assert!(!find("1.2").stop_hook_hint);
        assert!(!find("1.3").stop_hook_hint);
        assert!(!find("1.4").stop_hook_hint);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn clear_stop_hook_hint_for_agent_and_notify_state_busy_persists() {
        let mut t1 = mk_flow_task("1.1", "agy-1 的提示任务");
        t1.status = SwarmTaskStatus::Doing;
        t1.assignee = Some("agy-1".to_string());
        t1.stop_hook_hint = true;

        let mut t2 = mk_flow_task("1.2", "agy-2 的提示任务");
        t2.status = SwarmTaskStatus::Doing;
        t2.assignee = Some("agy-2".to_string());
        t2.stop_hook_hint = true;

        let (hub, ws_id, base) =
            scratch_test_hub("clear-hint-busy", vec![t1, t2], true);

        let resp = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "agy-1".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::NotifyState {
                state: AgentState::Busy,
                silent: false,
            },
        });
        assert!(resp.ok, "{}", resp.message);

        let disk_path = hub
            .arbiter_home
            .join("workspaces")
            .join(ws_id.to_string())
            .join("flows")
            .join("_scratch.json");
        let disk_ov: FlowRuntimeOverlay =
            serde_json::from_str(&fs::read_to_string(&disk_path).unwrap()).unwrap();
        assert!(!disk_ov.tasks.iter().find(|t| t.key == "1.1").unwrap().stop_hook_hint);
        assert!(disk_ov.tasks.iter().find(|t| t.key == "1.2").unwrap().stop_hook_hint);

        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            assert!(!SwarmHub::clear_stop_hook_hint_for_agent_locked(
                &hub.arbiter_home,
                ws_id,
                ws,
                "agy-1",
            ));
            assert!(SwarmHub::clear_stop_hook_hint_for_agent_locked(
                &hub.arbiter_home,
                ws_id,
                ws,
                "agy-2",
            ));
        }
        let disk_ov2: FlowRuntimeOverlay =
            serde_json::from_str(&fs::read_to_string(&disk_path).unwrap()).unwrap();
        assert!(!disk_ov2.tasks.iter().find(|t| t.key == "1.2").unwrap().stop_hook_hint);

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn flow_clear_stop_hint_returns_true_only_when_cleared() {
        let mut t1 = mk_flow_task("1.1", "带停顿提示的任务");
        t1.status = SwarmTaskStatus::Doing;
        t1.stop_hook_hint = true;

        let (hub, ws_id, base) = scratch_test_hub("clear-hint-ret", vec![t1], false);

        assert!(hub.flow_clear_stop_hint(ws_id, "1.1"));
        assert!(!hub.flow_get_overlay(ws_id).tasks[0].stop_hook_hint);
        assert!(!hub.flow_clear_stop_hint(ws_id, "1.1"));
        assert!(!hub.flow_clear_stop_hint(ws_id, "9.9"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn external_code_review_isolation_sanitizes_dirty_reviewer_and_queues_dedicated_session() {
        let mut dirty = mk_flow_task("1.1", "实现接口");
        dirty.status = SwarmTaskStatus::Doing;
        dirty.assignee = Some("coder-1".to_string());
        dirty.reviewer = Some("chat-free".to_string());

        let mut manual = mk_flow_task("1.2", "[人工验收] 页面确认");
        manual.status = SwarmTaskStatus::Doing;
        manual.assignee = Some("user".to_string());
        manual.reviewer = Some("dirty-rev".to_string());

        let (hub, ws_id, base) = scratch_test_hub("code-review-iso", vec![dirty, manual], false);
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.entry(ws_id).or_default();
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "coder-1",
                "coder",
                "dummy",
                "Dummy",
                None,
                Some("implement"),
                None,
            ));
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "critic-1",
                "reviewer",
                "dummy",
                "Dummy",
                None,
                Some("critic"),
                None,
            ));
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "chat-free",
                "worker",
                "dummy",
                "Dummy",
                None,
                None,
                None,
            ));
        }

        // 1. 默认关闭 external_code_review：提交后进 Review 但不投递、清理历史脏 reviewer，且写入时间线与 IPC 回执
        let resp = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "coder-1".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::SpecSubmit {
                key: "1.1".to_string(),
                note: Some("done".to_string()),
                files: Vec::new(),
                commits: Vec::new(),
            },
        });
        assert!(resp.ok);
        assert!(resp.message.contains("等待审查（未自动投递）"));
        let ov = hub.flow_get_overlay(ws_id);
        let t1 = ov.tasks.iter().find(|t| t.key == "1.1").unwrap();
        assert_eq!(t1.status, SwarmTaskStatus::Review);
        assert_eq!(t1.reviewer, None);
        assert!(!t1.review_delivered);
        assert!(hub.take_pending_code_reviews().is_empty());
        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            assert!(!ws.inboxes.contains_key("chat-free"));
            assert!(!ws.inboxes.contains_key("critic-1"));
            assert_eq!(ws.timeline.last().unwrap().kind, "review_pending_undelivered");
        }

        // 2. 开启 external_code_review：人工任务提交不入队；普通任务若无 code_review:<skey> 则入队等待后台拉起
        hub.flow_set_external_code_review(ws_id, true).unwrap();
        let m_res = hub.flow_submit_task(ws_id, "1.2", "user", None).unwrap();
        assert_eq!(m_res.reviewer, None);
        assert!(!m_res.review_delivered);
        assert!(hub.take_pending_code_reviews().is_empty());

        let t1_re = hub.flow_submit_task(ws_id, "1.1", "coder-1", None).unwrap();
        assert!(!t1_re.review_delivered);
        assert_eq!(t1_re.reviewer, None);
        let pending = hub.take_pending_code_reviews();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].change_key, "_scratch");
        assert_eq!(pending[0].task_key, "1.1");

        // 3. 挂载 code_review:_scratch 专属审查终端并投递（方案挑刺 terminal 即使标签是 critic 也不得被误接受）
        let wrong = hub.flow_deliver_code_review(
            ws_id,
            "1.1",
            "critic-1",
            "coder-1",
            "review".to_string(),
        );
        assert!(wrong.is_err());

        {
            let term_rev = spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "rev-dedicated",
                "reviewer",
                "dummy",
                "Dummy",
                None,
                Some("code_review:_scratch"),
                None,
            );
            term_rev.set_explicit_state(AgentState::Idle);
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            ws.terminals.push(term_rev);
        }
        assert!(
            hub.flow_deliver_code_review(
                ws_id,
                "1.1",
                "rev-dedicated",
                "coder-1",
                "review msg".to_string(),
            )
            .unwrap()
        );
        for _ in 0..30 {
            if hub
                .flow_get_overlay(ws_id)
                .tasks
                .iter()
                .find(|t| t.key == "1.1")
                .is_some_and(|t| t.review_delivered)
            {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let ov2 = hub.flow_get_overlay(ws_id);
        let t1_deliv = ov2.tasks.iter().find(|t| t.key == "1.1").unwrap();
        assert_eq!(t1_deliv.reviewer.as_deref(), Some("rev-dedicated"));
        assert!(t1_deliv.review_delivered);

        // 若任务已非 Review 态（如用户已通过勾选），flow_deliver_code_review 复核返回 Ok(false) 不误投
        hub.flow_approve_task(ws_id, "1.1", "user", None).unwrap();
        assert!(
            !hub.flow_deliver_code_review(
                ws_id,
                "1.1",
                "rev-dedicated",
                "coder-1",
                "late".to_string(),
            )
            .unwrap()
        );

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn flow_record_decision_writes_timeline_without_terminal_broadcast() {
        let (hub, ws_id, base) = scratch_test_hub("decision-no-broadcast", vec![], false);
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.entry(ws_id).or_default();
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "chat-1",
                "worker",
                "dummy",
                "Dummy",
                None,
                None,
                None,
            ));
        }
        let n = hub
            .flow_add_decision(ws_id, "统一使用 UTC 时间戳".to_string(), "agy-1")
            .unwrap();
        assert_eq!(n, 1);
        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            assert!(!ws.inboxes.contains_key("chat-1"));
            let ev = ws.timeline.last().unwrap();
            assert_eq!(ev.kind, "decision");
            assert_eq!(ev.to, "decisions.md");
        }
        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sync_design_legacy_baseline_dual_branch_and_docs_sha_guard() {
        let (hub, ws_id, base, chg) = bug_test_hub("legacy-dual");
        fs::write(chg.join("design.md"), "# Design v1\n").unwrap();
        let spec_root = base.join("spec_root");
        let dirs = vec![("spec_root".to_string(), chg.clone())];
        let legacy_sha = compute_legacy_design_docs_sha256(&dirs).unwrap();
        let expected_v2_sha = compute_design_docs_sha256(&dirs).unwrap();
        assert!(!is_legacy_design_docs_fingerprint(&expected_v2_sha));

        // 1. 存量无 v2: 基线且未改方案文档：直接 sync-design 静默升级，不升版、不清挑刺、不翻校验指纹
        hub.flow_sync_design_from_disk(ws_id, "planner").unwrap();
        seed_committed_critic_dispatch(&hub, ws_id, "agy-2");
        hub.flow_critic_verdict(ws_id, CriticOutcome::Pass, "ok".to_string(), "agy-2")
            .unwrap();
        hub.set_validate_snapshot(
            ws_id,
            true,
            "ok".to_string(),
            555,
            Some("val-sha-1".to_string()),
            "ctl",
        )
        .unwrap();
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            let ov = ws.flow_overlays.get_mut("demo-bug").unwrap();
            ov.design_docs_sha256 = Some(legacy_sha.clone());
        }
        hub.flow_sync_design_from_disk(ws_id, "planner").unwrap();
        let ov_upgraded = hub.flow_get_overlay(ws_id);
        assert_eq!(ov_upgraded.design_revision, 1);
        assert_eq!(ov_upgraded.design_docs_sha256.as_deref(), Some(expected_v2_sha.as_str()));
        assert_eq!(ov_upgraded.design_critic_reviewed_version, Some(1));
        assert_eq!(ov_upgraded.design_critic_reviewed_design_rev, Some(1));
        assert_eq!(ov_upgraded.validate_snapshot.as_ref().unwrap().fingerprint, 555);

        // 升级为 v2: 后仅修改 tasks.md 再 sync-design 仍不升版、不清挑刺
        fs::write(
            chg.join("tasks.md"),
            "# Tasks\n\n## Group 1\n\n- [x] 1.1 已完成任务\n- [ ] 1.2 新任务\n",
        )
        .unwrap();
        hub.flow_sync_design_from_disk(ws_id, "planner").unwrap();
        let ov_tasks_only = hub.flow_get_overlay(ws_id);
        assert_eq!(ov_tasks_only.design_revision, 1);
        assert_eq!(ov_tasks_only.design_critic_reviewed_version, Some(1));

        // 2. 存量无 v2: 基线但修订了方案文档（design.md）：直接 sync-design 正常升版、清挑刺；
        //    但因 validate_snapshot.docs_sha256.is_some()，不翻转 fingerprint
        let legacy_sha_2 = compute_legacy_design_docs_sha256(&dirs).unwrap();
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            let ov = ws.flow_overlays.get_mut("demo-bug").unwrap();
            ov.design_docs_sha256 = Some(legacy_sha_2);
        }
        fs::write(chg.join("design.md"), "# Design v2\n修订正文\n").unwrap();
        hub.flow_sync_design_from_disk(ws_id, "planner").unwrap();
        let ov_rev2 = hub.flow_get_overlay(ws_id);
        assert_eq!(ov_rev2.design_revision, 2);
        assert_eq!(ov_rev2.design_critic_reviewed_version, None);
        assert_eq!(ov_rev2.design_critic_reviewed_design_rev, None);
        assert_eq!(
            ov_rev2.validate_snapshot.as_ref().unwrap().fingerprint,
            555,
            "docs_sha256 存在时 sync-design 不应翻转 fingerprint"
        );

        // 3. flow_bump_design_revision 在 docs_sha256.is_some() 时同样不翻转 fingerprint
        hub.flow_bump_design_revision(ws_id, Some("v3:manual"))
            .unwrap();
        let ov_rev3 = hub.flow_get_overlay(ws_id);
        assert_eq!(ov_rev3.design_revision, 3);
        assert_eq!(
            ov_rev3.validate_snapshot.as_ref().unwrap().fingerprint,
            555,
            "docs_sha256 存在时 flow_bump_design_revision 不应翻转 fingerprint"
        );

        // 4. compute_design_docs_sha256 == None 时不覆盖原基线、不升版、不清挑刺
        seed_committed_critic_dispatch(&hub, ws_id, "agy-2");
        hub.flow_critic_verdict(ws_id, CriticOutcome::Pass, "ok".to_string(), "agy-2")
            .unwrap();
        let prev_sha = hub.flow_get_overlay(ws_id).design_docs_sha256.clone();
        fs::remove_file(chg.join("design.md")).unwrap();
        fs::remove_file(chg.join("test-plan.md")).unwrap();
        assert_eq!(compute_design_docs_sha256(&dirs), None);
        hub.flow_sync_design_from_disk(ws_id, "planner").unwrap();
        let ov_none = hub.flow_get_overlay(ws_id);
        assert_eq!(ov_none.design_revision, 3);
        assert_eq!(ov_none.design_docs_sha256, prev_sha);
        assert!(ov_none.design_critic_reviewed_version.is_some());

        // 5. flow_upgrade_design_docs_sha256_baseline 仅在匹配 change_key 且为旧版指纹时生效
        assert!(
            !hub.flow_upgrade_design_docs_sha256_baseline(ws_id, "demo-bug", "v3:new")
                .unwrap()
        );
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            ws.flow_overlays
                .get_mut("demo-bug")
                .unwrap()
                .design_docs_sha256 = Some("legacyhex123".to_string());
        }
        assert!(
            !hub.flow_upgrade_design_docs_sha256_baseline(ws_id, "other-chg", "v3:new")
                .unwrap()
        );
        assert!(
            hub.flow_upgrade_design_docs_sha256_baseline(ws_id, "demo-bug", "v3:new")
                .unwrap()
        );
        let ov_after_hlp = hub.flow_get_overlay(ws_id);
        assert_eq!(ov_after_hlp.design_docs_sha256.as_deref(), Some("v3:new"));
        assert_eq!(ov_after_hlp.design_revision, 3);
        assert!(ov_after_hlp.design_critic_reviewed_version.is_some());
        let _ = spec_root;

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn upgrade_legacy_design_baseline_pre_lock_in_all_11_entrypoints_and_zero_io_on_v2() {
        let (hub, ws_id, base, chg) = bug_test_hub("upgrade-11");
        hub.refresh_flow_from_tasks_file(ws_id);
        fs::write(chg.join("design.md"), "# Design v1\n").unwrap();
        let dirs = vec![("spec_root".to_string(), chg.clone())];
        let v2_sha = compute_design_docs_sha256(&dirs).unwrap();

        // v2: 基线零 IO：即便临时把 spec_root 指到不存在路径也不产生 IO 并直接返回 false
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            let mut cfg = ws.flow_config.clone().unwrap();
            cfg.spec_root = Some(base.join("nonexistent-spec-root"));
            ws.flow_config = Some(cfg);
            let ov = ensure_overlay_for_test(&hub, ws_id, ws, "demo-bug");
            ov.design_docs_sha256 = Some(v2_sha.clone());
        }
        assert!(!hub.upgrade_legacy_design_baseline_if_unmodified(ws_id));

        // 恢复真实 spec_root，构造 11 处调用均在无锁入口执行（不自死锁）并正确把旧版指纹升到 v2:
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            let mut cfg = ws.flow_config.clone().unwrap();
            cfg.spec_root = Some(base.join("spec_root"));
            ws.flow_config = Some(cfg);
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "agy-1",
                "coder",
                "codex",
                "Codex",
                None,
                Some("implement"),
                None,
            ));
        }

        let reset_legacy = || {
            let legacy_sha = compute_legacy_design_docs_sha256(&dirs).unwrap();
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            let ov = ws.flow_overlays.get_mut("demo-bug").unwrap();
            ov.design_docs_sha256 = Some(legacy_sha);
        };

        // 1. flow_set_design_sync_in_progress(false) 不触发；(true) 触发升级
        reset_legacy();
        hub.flow_set_design_sync_in_progress(ws_id, false).unwrap();
        assert!(is_legacy_design_docs_fingerprint(
            hub.flow_get_overlay(ws_id).design_docs_sha256.as_deref().unwrap()
        ));
        hub.flow_set_design_sync_in_progress(ws_id, true).unwrap();
        assert!(!is_legacy_design_docs_fingerprint(
            hub.flow_get_overlay(ws_id).design_docs_sha256.as_deref().unwrap()
        ));

        // 2. flow_mark_proposal_content_drifted
        reset_legacy();
        hub.flow_mark_proposal_content_drifted(ws_id, "sha-p1", 2, None)
            .unwrap();
        assert!(!is_legacy_design_docs_fingerprint(
            hub.flow_get_overlay(ws_id).design_docs_sha256.as_deref().unwrap()
        ));

        // 3. flow_amend_requirement_ex
        reset_legacy();
        hub.flow_amend_requirement_ex(ws_id, "补充范围".to_string(), "user", true, Some(3))
            .unwrap();
        assert!(!is_legacy_design_docs_fingerprint(
            hub.flow_get_overlay(ws_id).design_docs_sha256.as_deref().unwrap()
        ));

        // 4. flow_mark_proposal_version
        reset_legacy();
        hub.flow_mark_proposal_version(ws_id, 4, false).unwrap();
        assert!(!is_legacy_design_docs_fingerprint(
            hub.flow_get_overlay(ws_id).design_docs_sha256.as_deref().unwrap()
        ));

        // 5. flow_mark_design_dirty_rollback
        reset_legacy();
        hub.flow_mark_design_dirty_rollback(ws_id, "user", None)
            .unwrap();
        assert!(!is_legacy_design_docs_fingerprint(
            hub.flow_get_overlay(ws_id).design_docs_sha256.as_deref().unwrap()
        ));

        // 6. flow_add_task（升级必须在写入 tasks.md 前完成，因此调用后即便 tasks.md 已改，基线仍为 v2:）
        reset_legacy();
        let added = hub
            .flow_add_task(
                ws_id,
                Some("Group 1"),
                "新增测试任务".to_string(),
                None,
                None,
                Vec::new(),
                "user",
            )
            .unwrap();
        assert_eq!(
            hub.flow_get_overlay(ws_id).design_docs_sha256.as_deref(),
            Some(v2_sha.as_str())
        );

        // 7. flow_delete_task
        reset_legacy();
        hub.flow_delete_task(ws_id, &added.key).unwrap();
        assert_eq!(
            hub.flow_get_overlay(ws_id).design_docs_sha256.as_deref(),
            Some(v2_sha.as_str())
        );

        // 8. flow_approve_task
        reset_legacy();
        hub.flow_approve_task(ws_id, "9.1", "user", Some("ok".to_string()))
            .unwrap();
        assert_eq!(
            hub.flow_get_overlay(ws_id).design_docs_sha256.as_deref(),
            Some(v2_sha.as_str())
        );

        // 9. flow_reopen_task
        reset_legacy();
        hub.flow_reopen_task(ws_id, "9.1", "user", Some("返工".to_string()))
            .unwrap();
        assert_eq!(
            hub.flow_get_overlay(ws_id).design_docs_sha256.as_deref(),
            Some(v2_sha.as_str())
        );

        // 10. flow_manual_complete_task
        reset_legacy();
        hub.flow_manual_complete_task(ws_id, "9.1", "user", None)
            .unwrap();
        assert_eq!(
            hub.flow_get_overlay(ws_id).design_docs_sha256.as_deref(),
            Some(v2_sha.as_str())
        );

        // 11. flow_reject_task_with_findings
        reset_legacy();
        hub.flow_reject_task_with_findings(
            ws_id,
            "9.1",
            "user",
            "需要补充验证".to_string(),
            Vec::new(),
        )
        .unwrap();
        assert_eq!(
            hub.flow_get_overlay(ws_id).design_docs_sha256.as_deref(),
            Some(v2_sha.as_str())
        );

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    fn ensure_overlay_for_test<'a>(
        hub: &SwarmHub,
        ws_id: Uuid,
        ws: &'a mut WorkspaceSwarmState,
        skey: &str,
    ) -> &'a mut FlowRuntimeOverlay {
        SwarmHub::ensure_overlay_locked(&hub.arbiter_home, ws_id, ws, skey)
    }

    #[test]
    fn circuit_broken_queue_skips_auto_hop_hol_and_auto_critic_is_exempt() {
        let (hub, ws_id, base, _chg) = bug_test_hub("circuit-hol");
        let t_critic = spawn_dummy_terminal_with_stage(
            ws_id,
            &base,
            "critic-1",
            "reviewer",
            "codex",
            "Codex",
            None,
            Some("critic"),
            None,
        );
        let t_coder = spawn_dummy_terminal_with_stage(
            ws_id,
            &base,
            "coder-1",
            "coder",
            "codex",
            "Codex",
            None,
            Some("implement"),
            None,
        );
        // 先置 Busy 模拟在途，将多条消息压入队列
        t_critic.set_explicit_state(AgentState::Busy);
        t_coder.set_explicit_state(AgentState::Busy);
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            ws.terminals.push(t_critic.clone());
            ws.terminals.push(t_coder.clone());
            // 队头塞一条 is_auto_hop = true 消息，且达到 MAX_AUTO_HOPS
            ws.auto_hop_count = MAX_AUTO_HOPS;
            ws.inboxes.entry("critic-1".to_string()).or_default().push_back(
                PendingMessage {
                    from: "agy-1".to_string(),
                    from_header: "@agy-1".to_string(),
                    from_label: None,
                    content: "blocked auto hop msg".to_string(),
                    is_auto_hop: true,
                    delivery_kind: String::new(),
                    submission_uncertain: false,
                    review_dispatch_id: None,
                    pending_overlay_commit: false,
                    delivery_meta: None,
                    pre_compact_slot: None,
                },
            );
            ws.inboxes.entry("coder-1".to_string()).or_default().push_back(
                PendingMessage {
                    from: "user".to_string(),
                    from_header: "@user".to_string(),
                    from_label: None,
                    content: "manual msg to coder-1".to_string(),
                    is_auto_hop: false,
                    delivery_kind: String::new(),
                    submission_uncertain: false,
                    review_dispatch_id: None,
                    pending_overlay_commit: false,
                    delivery_meta: None,
                    pre_compact_slot: None,
                },
            );
        }

        // 1. actor == "auto" 豁免 is_auto_hop / MAX_AUTO_HOPS，即便 auto_hop_count == MAX_AUTO_HOPS 仍可入队为 is_auto_hop = false 且不触发熔断
        let critic_name = hub
            .flow_dispatch_design_critic(ws_id, "auto", Some("critic-1"))
            .unwrap();
        assert_eq!(critic_name, "critic-1");
        assert!(!hub.is_circuit_broken(ws_id));
        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            let q = ws.inboxes.get("critic-1").unwrap();
            assert_eq!(q.len(), 2);
            assert!(q[0].is_auto_hop);
            assert!(!q[1].is_auto_hop);
            assert!(q[1].content.contains("[方案挑刺 (Design Critic)]"));
        }

        // 2. 全部转 Idle：critic-1 队头的 auto_hop 消息会触发 circuit_broken = true 且退回队头并 continue；
        //    随后的循环中，非 auto_hop 的 auto 挑刺消息与 coder-1 的人工消息均不被队头阻塞、正常出队投递！
        t_critic.set_explicit_state(AgentState::Idle);
        t_coder.set_explicit_state(AgentState::Idle);
        let mut delivered_all = false;
        for _ in 0..30 {
            thread::sleep(Duration::from_millis(80));
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            let critic_delivered = ws
                .timeline
                .iter()
                .any(|e| e.kind == "design_critic" && e.to == "critic-1");
            let coder_delivered = ws
                .timeline
                .iter()
                .any(|e| e.kind == "delivered" && e.to == "coder-1");
            if critic_delivered && coder_delivered {
                delivered_all = true;
                assert!(ws.circuit_broken);
                let q = ws.inboxes.get("critic-1").unwrap();
                assert_eq!(q.len(), 1);
                assert!(q[0].is_auto_hop);
                assert!(!ws.inboxes.get("coder-1").is_some_and(|cq| !cq.is_empty()));
                break;
            }
        }
        assert!(delivered_all, "熔断态下非 auto_hop 挑刺消息与同 tick 后续终端消息应正常出队");

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn close_terminal_releases_ai_doing_and_review_and_records_session_released() {
        let mut t_doing_ai = mk_flow_task("1.1", "AI 正在实现的任务");
        t_doing_ai.status = SwarmTaskStatus::Doing;
        t_doing_ai.assignee = Some("coder-1".to_string());
        t_doing_ai.stop_hook_hint = true;

        let mut t_doing_manual = mk_flow_task("1.2", "[人工验收] 确认交互");
        t_doing_manual.status = SwarmTaskStatus::Doing;
        t_doing_manual.assignee = Some("coder-1".to_string());

        let mut t_doing_human = mk_flow_task("1.3", "人类认领的任务");
        t_doing_human.status = SwarmTaskStatus::Doing;
        t_doing_human.assignee = Some("user".to_string());

        let mut t_review_rev = mk_flow_task("1.4", "待审查任务");
        t_review_rev.status = SwarmTaskStatus::Review;
        t_review_rev.assignee = Some("coder-2".to_string());
        t_review_rev.reviewer = Some("coder-1".to_string());
        t_review_rev.review_delivered = true;

        let mut t_todo_residual = mk_flow_task("1.5", "Todo 残余指派任务");
        t_todo_residual.status = SwarmTaskStatus::Todo;
        t_todo_residual.assignee = Some("coder-1".to_string());
        t_todo_residual.stop_hook_hint = true;

        let (hub, ws_id, base) = scratch_test_hub(
            "close-release",
            vec![
                t_doing_ai,
                t_doing_manual,
                t_doing_human,
                t_review_rev,
                t_todo_residual,
            ],
            false,
        );
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "coder-1",
                "coder",
                "codex",
                "Codex",
                None,
                Some("implement"),
                None,
            ));
        }

        assert!(hub.close_terminal(ws_id, "coder-1"));

        let ov = hub.flow_get_overlay(ws_id);
        let find = |k: &str| ov.tasks.iter().find(|t| t.key == k).unwrap();

        let r1 = find("1.1");
        assert_eq!(r1.status, SwarmTaskStatus::Todo);
        assert_eq!(r1.assignee, None);
        assert!(!r1.stop_hook_hint);
        assert_eq!(r1.history.last().unwrap().kind, "session_released");

        let r2 = find("1.2");
        assert_eq!(r2.status, SwarmTaskStatus::Doing);
        assert_eq!(r2.assignee.as_deref(), Some("coder-1"));

        let r3 = find("1.3");
        assert_eq!(r3.status, SwarmTaskStatus::Doing);
        assert_eq!(r3.assignee.as_deref(), Some("user"));

        let r4 = find("1.4");
        assert_eq!(r4.status, SwarmTaskStatus::Todo);
        assert_eq!(r4.reviewer, None);
        assert!(!r4.review_delivered);
        assert_eq!(r4.active_review_dispatch_id, None);
        assert_eq!(r4.history.last().unwrap().kind, "session_released");

        let r5 = find("1.5");
        assert_eq!(r5.status, SwarmTaskStatus::Todo);
        assert_eq!(r5.assignee, None);
        assert!(!r5.stop_hook_hint);

        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            let ev = ws
                .timeline
                .iter()
                .rev()
                .find(|e| e.kind == "session_released")
                .expect("应记录 session_released 时间线事件");
            assert_eq!(ev.from, "system");
            assert_eq!(ev.to, "coder-1");
            assert_eq!(ev.from_label.as_deref(), Some("系统"));
            assert_eq!(ev.to_label, None);
        }

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn parallel_tasks_doing_ex_reclaims_offline_orphans_and_same_name_only_when_allowed() {
        let t_todo = mk_flow_task("1.1", "正常 Todo");

        let mut t_offline = mk_flow_task("1.2", "离线孤儿 Doing");
        t_offline.status = SwarmTaskStatus::Doing;
        t_offline.assignee = Some("dead-coder".to_string());

        let mut t_same_reclaim = mk_flow_task("1.3", "同名新终端复用孤儿 Doing");
        t_same_reclaim.status = SwarmTaskStatus::Doing;
        t_same_reclaim.assignee = Some("coder-1".to_string());

        let mut t_same_keep = mk_flow_task("1.4", "未在 reclaim_keys 中的同名 Doing");
        t_same_keep.status = SwarmTaskStatus::Doing;
        t_same_keep.assignee = Some("coder-1".to_string());

        let mut t_other_online = mk_flow_task("1.5", "第三方在线终端 Doing");
        t_other_online.status = SwarmTaskStatus::Doing;
        t_other_online.assignee = Some("coder-2".to_string());

        let mut t_human = mk_flow_task("1.6", "人类认领 Doing");
        t_human.status = SwarmTaskStatus::Doing;
        t_human.assignee = Some("user".to_string());

        let mut t_manual = mk_flow_task("1.7", "[人工验收] 离线 Doing 也不得抢占");
        t_manual.status = SwarmTaskStatus::Doing;
        t_manual.assignee = Some("dead-coder".to_string());

        let mut t_shell_orphan = mk_flow_task("1.8", "Shell 终端占坑算离线孤儿");
        t_shell_orphan.status = SwarmTaskStatus::Doing;
        t_shell_orphan.assignee = Some("shell-1".to_string());

        let (hub, ws_id, base) = scratch_test_hub(
            "parallel-reclaim",
            vec![
                t_todo,
                t_offline,
                t_same_reclaim,
                t_same_keep,
                t_other_online,
                t_human,
                t_manual,
                t_shell_orphan,
            ],
            false,
        );
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "coder-1",
                "coder",
                "codex",
                "Codex",
                None,
                Some("implement"),
                None,
            ));
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "coder-2",
                "coder",
                "codex",
                "Codex",
                None,
                Some("implement"),
                None,
            ));
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "shell-1",
                "shell",
                "shell",
                "Shell",
                None,
                None,
                None,
            ));
        }

        let all_keys: Vec<String> = ["1.1", "1.2", "1.3", "1.4", "1.5", "1.6", "1.7", "1.8"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let moved = hub
            .flow_mark_parallel_tasks_doing_ex(
                ws_id,
                &all_keys,
                "coder-1",
                &["1.3".to_string()],
                true,
            )
            .unwrap();
        let moved_keys: Vec<&str> = moved.iter().map(|t| t.key.as_str()).collect();
        assert_eq!(moved_keys, vec!["1.1", "1.2", "1.3", "1.8"]);

        let ov = hub.flow_get_overlay(ws_id);
        let find = |k: &str| ov.tasks.iter().find(|t| t.key == k).unwrap();
        assert_eq!(find("1.5").assignee.as_deref(), Some("coder-2"));
        assert_eq!(find("1.6").assignee.as_deref(), Some("user"));
        assert_eq!(find("1.7").assignee.as_deref(), Some("dead-coder"));

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn reopen_clears_offline_assignee_and_dispatch_falls_back_to_online_implement_agent() {
        let mut t1 = mk_flow_task("1.1", "离线执行者已完成任务");
        t1.status = SwarmTaskStatus::Done;
        t1.assignee = Some("dead-coder".to_string());
        t1.review_delivered = true;
        t1.stop_hook_hint = true;

        let mut t2 = mk_flow_task("1.2", "在线执行者任务");
        t2.status = SwarmTaskStatus::Review;
        t2.assignee = Some("impl-online".to_string());
        t2.review_delivered = true;
        t2.stop_hook_hint = true;

        let mut t3 = mk_flow_task("1.3", "人类执行者任务");
        t3.status = SwarmTaskStatus::Done;
        t3.assignee = Some("user".to_string());
        t3.review_delivered = true;

        let mut t4 = mk_flow_task("1.4", "残留离线 Shell 指派待派发任务");
        t4.status = SwarmTaskStatus::Todo;
        t4.assignee = Some("shell-only".to_string());

        let (hub, ws_id, base) = scratch_test_hub("reopen-dispatch", vec![t1, t2, t3, t4], false);
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "impl-online",
                "coder",
                "codex",
                "Codex",
                None,
                Some("implement"),
                None,
            ));
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "shell-only",
                "shell",
                "shell",
                "Shell",
                None,
                None,
                None,
            ));
        }

        let r1 = hub
            .flow_reopen_task(ws_id, "1.1", "user", Some("重开".to_string()))
            .unwrap();
        assert_eq!(r1.status, SwarmTaskStatus::Todo);
        assert_eq!(r1.assignee, None);
        assert!(!r1.review_delivered);
        assert!(!r1.stop_hook_hint);

        let r2 = hub.flow_reopen_task(ws_id, "1.2", "user", None).unwrap();
        assert_eq!(r2.assignee.as_deref(), Some("impl-online"));
        assert!(!r2.review_delivered);
        assert!(!r2.stop_hook_hint);

        let r3 = hub.flow_reopen_task(ws_id, "1.3", "user", None).unwrap();
        assert_eq!(r3.assignee.as_deref(), Some("user"));
        assert!(!r3.review_delivered);

        // dispatch_task_locked 对离线/shell 历史 task_assignee 应回退 StageSlot::Implement 在线终端
        let d4 = hub.flow_dispatch_task(ws_id, "1.4", "user", None).unwrap();
        assert_eq!(d4.status, SwarmTaskStatus::Doing);
        assert_eq!(d4.assignee.as_deref(), Some("impl-online"));

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn flow_update_task_meta_validates_atomically_and_resets_review_delivered() {
        let mut t1 = mk_flow_task("1.1", "普通任务");
        t1.status = SwarmTaskStatus::Review;
        t1.assignee = Some("coder-1".to_string());
        t1.reviewer = Some("rev-1".to_string());
        t1.review_delivered = true;

        let mut t_manual = mk_flow_task("1.2", "[人工验收] 手动验收");
        t_manual.status = SwarmTaskStatus::Doing;
        t_manual.assignee = Some("user".to_string());
        t_manual.reviewer = Some("rev-1".to_string());
        t_manual.review_delivered = true;

        let (hub, ws_id, base) = scratch_test_hub("meta-atomic", vec![t1, t_manual], false);
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "coder-1",
                "coder",
                "codex",
                "Codex",
                None,
                Some("implement"),
                None,
            ));
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "critic-1",
                "reviewer",
                "codex",
                "Codex",
                None,
                Some("critic"),
                None,
            ));
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "rev-1",
                "reviewer",
                "codex",
                "Codex",
                None,
                Some("code_review:_scratch"),
                None,
            ));
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "rev-2",
                "reviewer",
                "codex",
                "Codex",
                None,
                Some("code_review:_scratch"),
                None,
            ));
        }

        // 1. external_code_review == false 时禁止非空指定审查人，且原子拒绝不修改 assignee/reviewer/review_delivered
        assert!(
            hub.flow_update_task_meta(
                ws_id,
                "1.1",
                Some("coder-2".to_string()),
                Some("rev-2".to_string()),
                None,
            )
            .is_err()
        );
        let ov0 = hub.flow_get_overlay(ws_id);
        let snap0 = ov0.tasks.iter().find(|t| t.key == "1.1").unwrap();
        assert_eq!(snap0.assignee.as_deref(), Some("coder-1"));
        assert_eq!(snap0.reviewer.as_deref(), Some("rev-1"));
        assert!(snap0.review_delivered);

        // 2. 即使 external_code_review == false 或人工验收任务，传 Some("") 允许清空为 None 并同步置 review_delivered = false
        let cleared_manual = hub
            .flow_update_task_meta(ws_id, "1.2", None, Some(String::new()), None)
            .unwrap();
        assert_eq!(cleared_manual.reviewer, None);
        assert!(!cleared_manual.review_delivered);

        // 3. 开启 external_code_review 后原子校验：拒绝 critic、拒绝自审、拒绝 [人工验收]
        hub.flow_set_external_code_review(ws_id, true).unwrap();
        assert!(
            hub.flow_update_task_meta(
                ws_id,
                "1.1",
                Some("coder-new".to_string()),
                Some("critic-1".to_string()),
                None,
            )
            .is_err()
        );
        assert!(
            hub.flow_update_task_meta(
                ws_id,
                "1.1",
                Some("@rev-2".to_string()),
                Some("@rev-2".to_string()),
                None,
            )
            .is_err()
        );
        assert!(
            hub.flow_update_task_meta(
                ws_id,
                "1.2",
                None,
                Some("rev-1".to_string()),
                None,
            )
            .is_err()
        );
        let ov1 = hub.flow_get_overlay(ws_id);
        let snap1 = ov1.tasks.iter().find(|t| t.key == "1.1").unwrap();
        assert_eq!(snap1.assignee.as_deref(), Some("coder-1"));
        assert_eq!(snap1.reviewer.as_deref(), Some("rev-1"));
        assert!(snap1.review_delivered);

        // 4. 切换合规审查人 @rev1 -> @rev2 同步重置 review_delivered = false
        let switched = hub
            .flow_update_task_meta(ws_id, "1.1", None, Some("@rev-2".to_string()), None)
            .unwrap();
        assert_eq!(switched.reviewer.as_deref(), Some("rev-2"));
        assert!(!switched.review_delivered);

        // 5. 仅更新 assignee 与既有 reviewer 冲突时，自动清空 reviewer 并重置 review_delivered = false
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            let ov = ws.flow_overlays.get_mut("_scratch").unwrap();
            ov.tasks[0].review_delivered = true;
        }
        let conflict_cleared = hub
            .flow_update_task_meta(ws_id, "1.1", Some("@rev-2".to_string()), None, None)
            .unwrap();
        assert_eq!(conflict_cleared.assignee.as_deref(), Some("rev-2"));
        assert_eq!(conflict_cleared.reviewer, None);
        assert!(!conflict_cleared.review_delivered);

        // 6. 传 Some("") 清空普通任务也重置 review_delivered = false
        hub.flow_update_task_meta(
            ws_id,
            "1.1",
            Some("coder-1".to_string()),
            Some("rev-1".to_string()),
            None,
        )
        .unwrap();
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            ws.flow_overlays.get_mut("_scratch").unwrap().tasks[0].review_delivered = true;
        }
        let empty_cleared = hub
            .flow_update_task_meta(ws_id, "1.1", None, Some(String::new()), None)
            .unwrap();
        assert_eq!(empty_cleared.reviewer, None);
        assert!(!empty_cleared.review_delivered);

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sanitize_overlay_reviewers_preserves_manual_delivered_in_default_mode_and_heals_split_state() {
        let mut t_manual_delivered = mk_flow_task("1.1", "默认模式手动已投递活跃审查");
        t_manual_delivered.status = SwarmTaskStatus::Review;
        t_manual_delivered.assignee = Some("coder-1".to_string());
        t_manual_delivered.reviewer = Some("rev-1".to_string());
        t_manual_delivered.review_delivered = true;
        t_manual_delivered.active_review_dispatch_id = Some("1".to_string());

        let mut t_undelivered = mk_flow_task("1.2", "未投递审查");
        t_undelivered.status = SwarmTaskStatus::Review;
        t_undelivered.assignee = Some("coder-1".to_string());
        t_undelivered.reviewer = Some("rev-1".to_string());
        t_undelivered.clear_review_dispatch();

        let mut t_split_brain = mk_flow_task("1.3", "分裂态");
        t_split_brain.status = SwarmTaskStatus::Review;
        t_split_brain.reviewer = None;
        t_split_brain.review_delivered = true;

        let mut t_crash_rev = mk_flow_task("1.4", "审查会话将崩溃");
        t_crash_rev.status = SwarmTaskStatus::Review;
        t_crash_rev.assignee = Some("coder-1".to_string());
        t_crash_rev.reviewer = Some("rev-crash".to_string());
        t_crash_rev.review_delivered = true;
        t_crash_rev.active_review_dispatch_id = Some("2".to_string());

        let (hub, ws_id, base) = scratch_test_hub(
            "sanitize-reviewers",
            vec![t_manual_delivered, t_undelivered, t_split_brain, t_crash_rev],
            false,
        );
        let term_crash = spawn_dummy_terminal_with_stage(
            ws_id,
            &base,
            "rev-crash",
            "reviewer",
            "codex",
            "Codex",
            None,
            Some("code_review:_scratch"),
            None,
        );
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "rev-1",
                "reviewer",
                "codex",
                "Codex",
                None,
                Some("code_review:_scratch"),
                None,
            ));
            ws.terminals.push(term_crash.clone());
        }

        // 模拟 rev-crash 崩溃转 Exited（不走 close_terminal）
        term_crash.kill();

        // 1. external_code_review == false 下周期轮询 sync_and_get_flow_tasks（force_clear_when_disabled = false）：
        //    - 保留 1.1（Review + review_delivered + 在线合规）
        //    - 清空 1.2（review_delivered == false）
        //    - 自愈 1.3（reviewer == None && review_delivered == true -> false）
        //    - 清空 1.4（rev-crash 已 Exited -> reviewer = None, review_delivered = false）
        let synced = hub.sync_and_get_flow_tasks(ws_id, None);
        let s1 = synced.iter().find(|t| t.key == "1.1").unwrap();
        assert_eq!(s1.reviewer.as_deref(), Some("rev-1"));
        assert!(s1.review_delivered);

        let s2 = synced.iter().find(|t| t.key == "1.2").unwrap();
        assert_eq!(s2.reviewer, None);
        assert!(!s2.review_delivered);

        let s3 = synced.iter().find(|t| t.key == "1.3").unwrap();
        assert_eq!(s3.reviewer, None);
        assert!(!s3.review_delivered);

        let s4 = synced.iter().find(|t| t.key == "1.4").unwrap();
        assert_eq!(s4.reviewer, None);
        assert!(!s4.review_delivered);

        // 2. 显式调用 flow_set_external_code_review(ws_id, false)（force_clear_when_disabled = true）全清并重置 review_delivered
        hub.flow_set_external_code_review(ws_id, false).unwrap();
        let ov_after_disable = hub.flow_get_overlay(ws_id);
        let d1 = ov_after_disable.tasks.iter().find(|t| t.key == "1.1").unwrap();
        assert_eq!(d1.reviewer, None);
        assert!(!d1.review_delivered);

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn exit_review_paths_reset_review_delivered_while_escalation_preserves_it_and_reject_checks_implement_stage() {
        let make_rev = |k: &str, rounds: u32| {
            let mut t = mk_flow_task(k, &format!("任务 {k}"));
            t.status = SwarmTaskStatus::Review;
            t.assignee = Some("coder-chat".to_string());
            t.reviewer = Some("rev-1".to_string());
            t.review_delivered = true;
            t.review_rounds = rounds;
            t
        };
        let mut t_escalate = make_rev("1.9", 3);
        t_escalate.assignee = Some("impl-1".to_string());

        let (hub, ws_id, base) = scratch_test_hub(
            "exit-review-paths",
            vec![
                make_rev("1.1", 0), // approve
                make_rev("1.2", 0), // reject (!hit_escalation) + routing guard
                make_rev("1.3", 0), // resolve_escalation(false)
                make_rev("1.4", 0), // reopen
                make_rev("1.5", 0), // manual_complete
                make_rev("1.6", 0), // claim
                make_rev("1.7", 0), // hot_swap
                make_rev("1.8", 0), // dispatch_task_locked
                t_escalate,         // reject (hit_escalation == true)
            ],
            false,
        );
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            let mut cfg = ws.flow_config.clone().unwrap();
            cfg.max_auto_review_rounds = 3;
            ws.flow_config = Some(cfg);
            // coder-chat 为自由聊天终端（phase_tag = None），critic-1 为方案挑刺终端，impl-1 为 Implement 终端
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "coder-chat",
                "coder",
                "codex",
                "Codex",
                None,
                None,
                None,
            ));
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "critic-1",
                "reviewer",
                "codex",
                "Codex",
                None,
                Some("critic"),
                None,
            ));
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "impl-1",
                "coder",
                "codex",
                "Codex",
                None,
                Some("implement"),
                None,
            ));
        }

        // 1.1 approve
        let (r1, _) = hub.flow_approve_task(ws_id, "1.1", "user", None).unwrap();
        assert_eq!(r1.status, SwarmTaskStatus::Done);
        assert!(!r1.review_delivered);

        // 1.2 reject (!hit_escalation) 且验证不向自由聊天 coder-chat 派发，回退到 StageSlot::Implement impl-1
        let r2 = hub
            .flow_reject_task_with_findings(ws_id, "1.2", "rev-1", "修复边界".to_string(), vec![])
            .unwrap();
        assert_eq!(r2.status, SwarmTaskStatus::Doing);
        assert!(!r2.review_delivered);
        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            assert!(!ws.inboxes.contains_key("coder-chat"));
            assert!(!ws.inboxes.contains_key("critic-1"));
            assert!(ws.inboxes.contains_key("impl-1"));
        }

        // 1.3 resolve_escalation(false)
        let r3 = hub.flow_resolve_escalation(ws_id, "1.3", false).unwrap();
        assert_eq!(r3.status, SwarmTaskStatus::Doing);
        assert!(!r3.review_delivered);

        // 1.4 reopen
        let r4 = hub.flow_reopen_task(ws_id, "1.4", "user", None).unwrap();
        assert_eq!(r4.status, SwarmTaskStatus::Todo);
        assert!(!r4.review_delivered);

        // 1.5 manual_complete
        let (r5, _) = hub
            .flow_manual_complete_task(ws_id, "1.5", "user", None)
            .unwrap();
        assert_eq!(r5.status, SwarmTaskStatus::Done);
        assert!(!r5.review_delivered);

        // 1.6 claim
        let r6 = hub.flow_claim_task(ws_id, "1.6", "impl-1").unwrap();
        assert_eq!(r6.status, SwarmTaskStatus::Doing);
        assert!(!r6.review_delivered);

        // 1.7 hot_swap
        let r7 = hub
            .flow_hot_swap_task(ws_id, "1.7", "impl-1", "user", None)
            .unwrap();
        assert_eq!(r7.status, SwarmTaskStatus::Doing);
        assert!(!r7.review_delivered);

        // 1.8 dispatch_task_locked
        let r8 = hub
            .flow_dispatch_task(ws_id, "1.8", "user", Some("impl-1".to_string()))
            .unwrap();
        assert_eq!(r8.status, SwarmTaskStatus::Doing);
        assert!(!r8.review_delivered);

        // 1.9 升级后保留 Review 态，旧投递已消费，等待桌面人工裁决。
        let r9 = hub
            .flow_reject_task_with_findings(
                ws_id,
                "1.9",
                "rev-1",
                "超过上限升级".to_string(),
                vec![],
            )
            .unwrap();
        assert_eq!(r9.status, SwarmTaskStatus::Review);
        assert!(r9.escalated);
        assert!(!r9.review_delivered);
        assert_eq!(r9.active_review_dispatch_id, None);

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sync_tasks_and_sync_design_intercept_checked_rework_roll_back_md_and_stay_idempotent() {
        let (hub, ws_id, base, chg) = bug_test_hub("merge-intercept");
        fs::write(chg.join("design.md"), "# Design\n").unwrap();
        let tasks_path = chg.join("tasks.md");
        fs::write(
            &tasks_path,
            "# Tasks\n\n## Group 1\n\n- [ ] 1.1 初审任务\n- [ ] 1.2 返工任务\n",
        )
        .unwrap();
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "coder-1",
                "coder",
                "codex",
                "Codex",
                None,
                Some("implement"),
                None,
            ));
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "rev-1",
                "reviewer",
                "codex",
                "Codex",
                None,
                Some("code_review:demo-bug"),
                None,
            ));
        }

        // 先初始化同步并设置 1.2 为返工轮（Doing, review_rounds = 1）
        hub.refresh_flow_from_tasks_file(ws_id);
        hub.flow_set_external_code_review(ws_id, true).unwrap();
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            let ov = ws.flow_overlays.get_mut("demo-bug").unwrap();
            let t2 = ov.tasks.iter_mut().find(|t| t.key == "1.2").unwrap();
            t2.status = SwarmTaskStatus::Doing;
            t2.assignee = Some("coder-1".to_string());
            t2.review_rounds = 1;
        }

        // 1. 磁盘勾选 1.1（review_rounds == 0）与 1.2（review_rounds == 1），调用 sync_and_get_flow_tasks
        fs::write(
            &tasks_path,
            "# Tasks\n\n## Group 1\n\n- [x] 1.1 初审任务\n- [x] 1.2 返工任务\n",
        )
        .unwrap();
        let parsed_checked = parse_tasks_markdown(&tasks_path);
        let synced1 = hub.sync_and_get_flow_tasks(ws_id, Some(&parsed_checked));
        for key in ["1.1", "1.2"] {
            let t = synced1.iter().find(|t| t.key == key).unwrap();
            assert_eq!(t.status, SwarmTaskStatus::Review);
            // 入队成功即 Delivered，不等待终端 Stage 3 `\r`
            assert_eq!(t.reviewer.as_deref(), Some("rev-1"));
            assert!(t.review_delivered);
            assert_eq!(
                t.history
                    .iter()
                    .filter(|e| e.kind == "md_checked_pending_review")
                    .count(),
                1
            );
        }
        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            assert_eq!(ws.inboxes.get("rev-1").map(|q| q.len()), Some(2));
        }
        // tasks.md 已被同步还原为 [ ]
        let md_after_1 = fs::read_to_string(&tasks_path).unwrap();
        assert!(md_after_1.contains("- [ ] 1.1 初审任务"));
        assert!(md_after_1.contains("- [ ] 1.2 返工任务"));
        assert_eq!(
            hub.timeline_events(ws_id)
                .iter()
                .filter(|e| e.kind == "md_checked_pending_review")
                .count(),
            2
        );

        // 2. 连续第二次轮询传入仍含 [x] 的快照：保持 Review 幂等（不穿透 Done、不重复写事件、不重复入队）
        let synced2 = hub.sync_and_get_flow_tasks(ws_id, Some(&parsed_checked));
        for key in ["1.1", "1.2"] {
            let t = synced2.iter().find(|t| t.key == key).unwrap();
            assert_eq!(t.status, SwarmTaskStatus::Review);
            assert_eq!(t.reviewer.as_deref(), Some("rev-1"));
            assert!(t.review_delivered);
            assert_eq!(
                t.history
                    .iter()
                    .filter(|e| e.kind == "md_checked_pending_review")
                    .count(),
                1
            );
        }
        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            assert_eq!(ws.inboxes.get("rev-1").map(|q| q.len()), Some(2));
        }
        assert_eq!(
            hub.timeline_events(ws_id)
                .iter()
                .filter(|e| e.kind == "md_checked_pending_review")
                .count(),
            2
        );

        // 3. flow_approve_task 正常通过先置 Done 再勾选 [x]，随后刷新不被误拦
        hub.flow_approve_task(ws_id, "1.1", "rev-1", None).unwrap();
        let md_after_approve = fs::read_to_string(&tasks_path).unwrap();
        assert!(md_after_approve.contains("- [x] 1.1 初审任务"));
        let parsed_after_approve = parse_tasks_markdown(&tasks_path);
        let synced3 = hub.sync_and_get_flow_tasks(ws_id, Some(&parsed_after_approve));
        assert_eq!(
            synced3.iter().find(|t| t.key == "1.1").unwrap().status,
            SwarmTaskStatus::Done
        );

        // 4. flow_sync_design_from_disk 同样拦截返工轮勾选并还原 tasks.md 与写时间线
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            let ov = ws.flow_overlays.get_mut("demo-bug").unwrap();
            let t2 = ov.tasks.iter_mut().find(|t| t.key == "1.2").unwrap();
            t2.status = SwarmTaskStatus::Doing;
            t2.review_rounds = 2;
        }
        fs::write(
            &tasks_path,
            "# Tasks\n\n## Group 1\n\n- [x] 1.1 初审任务\n- [x] 1.2 返工任务\n",
        )
        .unwrap();
        hub.flow_sync_design_from_disk(ws_id, "planner").unwrap();
        let ov_sync = hub.flow_get_overlay(ws_id);
        assert_eq!(
            ov_sync.tasks.iter().find(|t| t.key == "1.2").unwrap().status,
            SwarmTaskStatus::Review
        );
        let md_after_design_sync = fs::read_to_string(&tasks_path).unwrap();
        assert!(md_after_design_sync.contains("- [ ] 1.2 返工任务"));
        assert_eq!(
            hub.timeline_events(ws_id)
                .iter()
                .filter(|e| e.kind == "md_checked_pending_review")
                .count(),
            3
        );

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn submit_outcome_and_deliver_code_review_enforce_self_review_circuit_failure_and_busy_queue() {
        let mut t1 = mk_flow_task("1.1", "实现与自审防线");
        t1.status = SwarmTaskStatus::Doing;
        t1.assignee = Some("rev-self".to_string());

        let mut t2 = mk_flow_task("1.2", "正常独立审查投递");
        t2.status = SwarmTaskStatus::Doing;
        t2.assignee = Some("coder-1".to_string());

        let mut t3 = mk_flow_task("1.3", "[人工验收] 人工确认");
        t3.status = SwarmTaskStatus::Doing;
        t3.assignee = Some("user".to_string());

        let mut t4 = mk_flow_task("1", "数字键 TaskUpdate");
        t4.status = SwarmTaskStatus::Doing;
        t4.assignee = Some("rev-self".to_string());

        let (hub, ws_id, base) = scratch_test_hub("submit-outcome", vec![t1, t2, t3, t4], false);
        let term_rev_self = spawn_dummy_terminal_with_stage(
            ws_id,
            &base,
            "rev-self",
            "reviewer",
            "codex",
            "Codex",
            None,
            Some("code_review:_scratch"),
            None,
        );
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            ws.terminals.push(spawn_dummy_terminal_with_stage(
                ws_id,
                &base,
                "coder-1",
                "coder",
                "codex",
                "Codex",
                None,
                Some("implement"),
                None,
            ));
            ws.terminals.push(term_rev_self.clone());
        }

        // 1. 未开启开关：NotAutoDelivered + IPC 区分文案
        let (sub_off, out_off) = hub
            .flow_submit_task_with_outcome(ws_id, "1.2", "coder-1", None)
            .unwrap();
        assert_eq!(out_off, ReviewDeliveryOutcome::NotAutoDelivered);
        assert!(!sub_off.review_delivered);

        // 人工任务：NotAutoDelivered 且不写未投递告警
        let resp_manual = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "user".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::SpecSubmit {
                key: "1.3".to_string(),
                note: None,
                files: Vec::new(),
                commits: Vec::new(),
            },
        });
        assert!(resp_manual.ok);
        assert!(!resp_manual.message.contains("未自动投递"));

        // 2. 开启开关：actor = "user" 提交 1.1（assignee = "rev-self"），不得选中 rev-self 自审！
        //    无其他合规审查终端时返回 QueuedBackgroundSpawn
        hub.flow_set_external_code_review(ws_id, true).unwrap();
        let (sub_self, out_self) = hub
            .flow_submit_task_with_outcome(ws_id, "1.1", "user", None)
            .unwrap();
        assert_eq!(out_self, ReviewDeliveryOutcome::QueuedBackgroundSpawn);
        assert_eq!(sub_self.reviewer, None);
        assert!(!sub_self.review_delivered);
        let _ = hub.take_pending_code_reviews();

        // IPC TaskUpdate -> Review 也应返回 QueuedBackgroundSpawn 文案
        let resp_tu = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "user".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::TaskUpdate {
                id: 1,
                status: SwarmTaskStatus::Review,
                note: None,
                review_dispatch_id: None,
            },
        });
        assert!(resp_tu.ok);
        assert!(
            resp_tu
                .message
                .contains("等待审查（未自动投递，后台拉起独立审查会话中）")
        );
        let _ = hub.take_pending_code_reviews();

        let resp_spec_q = hub.handle_ipc(IpcRequestEnvelope {
            workspace_id: ws_id,
            from_agent: "user".to_string(),
            auth_token: String::new(),
            caller_token: String::new(),
            client_flavor: None,
            request: IpcRequest::SpecSubmit {
                key: "1.1".to_string(),
                note: None,
                files: Vec::new(),
                commits: Vec::new(),
            },
        });
        assert!(resp_spec_q.ok);
        assert!(
            resp_spec_q
                .message
                .contains("等待审查（未自动投递，后台拉起独立审查会话中）")
        );
        let _ = hub.take_pending_code_reviews();

        // flow_deliver_code_review 人工触发（actor = "user"）同样必须拒绝对 task.assignee ("rev-self") 自审
        assert!(
            hub.flow_deliver_code_review(
                ws_id,
                "1.1",
                "rev-self",
                "user",
                "self review".to_string(),
            )
            .is_err()
        );

        // 3. 挂载另一独立合规审查终端 rev-ok（Busy 态，测试非熔断排队 Ok(false)）
        let term_rev_ok = spawn_dummy_terminal_with_stage(
            ws_id,
            &base,
            "rev-ok",
            "reviewer",
            "codex",
            "Codex",
            None,
            Some("code_review:_scratch"),
            None,
        );
        term_rev_ok.set_explicit_state(AgentState::Busy);
        {
            let mut map = hub.workspaces.lock().unwrap();
            map.get_mut(&ws_id).unwrap().terminals.push(term_rev_ok.clone());
        }

        // 3a. 命中熔断（auto_hop_count >= MAX_AUTO_HOPS）：
        //     - flow_submit_task_with_outcome 不入 ws.inboxes、不置 review_delivered、写 review_pending_undelivered、返回 NotAutoDelivered
        //     - flow_deliver_code_review 不入 ws.inboxes、不置 review_delivered、返回 Err
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            ws.auto_hop_count = MAX_AUTO_HOPS;
            ws.inboxes.clear();
        }
        let (sub_cb, out_cb) = hub
            .flow_submit_task_with_outcome(ws_id, "1.2", "coder-1", None)
            .unwrap();
        assert_eq!(out_cb, ReviewDeliveryOutcome::NotAutoDelivered);
        assert_eq!(sub_cb.reviewer, None);
        assert!(!sub_cb.review_delivered);
        assert_eq!(
            sub_cb.history.last().unwrap().kind,
            "review_pending_undelivered"
        );
        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            assert!(ws.circuit_broken);
            assert!(!ws.inboxes.contains_key("rev-ok"));
            assert_eq!(ws.timeline.last().unwrap().kind, "review_pending_undelivered");
        }
        assert!(
            hub.flow_deliver_code_review(
                ws_id,
                "1.2",
                "rev-ok",
                "coder-1",
                "blocked".to_string(),
            )
            .is_err()
        );
        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            assert!(!ws.inboxes.contains_key("rev-ok"));
        }
        assert!(!hub.flow_get_overlay(ws_id).tasks[1].review_delivered);

        // 3b. 解除熔断后模拟 deliver_or_enqueue_locked 返回 Err（fail_next_delivery = true）：
        //     - flow_submit_task_with_outcome 回滚 reviewer = None, review_delivered = false 并写 review_pending_undelivered 返回 NotAutoDelivered
        //     - flow_deliver_code_review 返回 Err 且不置 review_delivered = true
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            ws.circuit_broken = false;
            ws.auto_hop_count = 0;
            ws.fail_next_delivery = true;
        }
        let (sub_err, out_err) = hub
            .flow_submit_task_with_outcome(ws_id, "1.2", "coder-1", None)
            .unwrap();
        assert_eq!(out_err, ReviewDeliveryOutcome::NotAutoDelivered);
        assert_eq!(sub_err.reviewer, None);
        assert!(!sub_err.review_delivered);
        assert_eq!(
            sub_err.history.last().unwrap().kind,
            "review_pending_undelivered"
        );

        {
            let mut map = hub.workspaces.lock().unwrap();
            map.get_mut(&ws_id).unwrap().fail_next_delivery = true;
        }
        assert!(
            hub.flow_deliver_code_review(
                ws_id,
                "1.2",
                "rev-ok",
                "coder-1",
                "fail inject".to_string(),
            )
            .is_err()
        );
        let ov_after_err = hub.flow_get_overlay(ws_id);
        let t2_after_err = ov_after_err.tasks.iter().find(|t| t.key == "1.2").unwrap();
        assert_eq!(t2_after_err.reviewer, None);
        assert!(!t2_after_err.review_delivered);

        // 3c. 非熔断且终端 Busy：入队成功即 Delivered（8528bcf 语义，不等 PTY 提交）
        let (sub_queued, out_queued) = hub
            .flow_submit_task_with_outcome(ws_id, "1.2", "coder-1", None)
            .unwrap();
        assert_eq!(out_queued, ReviewDeliveryOutcome::Delivered);
        assert_eq!(sub_queued.reviewer.as_deref(), Some("rev-ok"));
        assert!(sub_queued.review_delivered);
        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            assert_eq!(ws.inboxes.get("rev-ok").map(|q| q.len()), Some(1));
        }

        // 重置 1.2 为未投递再测 flow_deliver_code_review：入队成功即 Delivered
        {
            let mut map = hub.workspaces.lock().unwrap();
            let ws = map.get_mut(&ws_id).unwrap();
            ws.inboxes.clear();
            let t2_mut = ws
                .flow_overlays
                .get_mut("_scratch")
                .unwrap()
                .tasks
                .iter_mut()
                .find(|t| t.key == "1.2")
                .unwrap();
            t2_mut.reviewer = None;
            t2_mut.clear_review_dispatch();
        }
        assert!(
            hub.flow_deliver_code_review(
                ws_id,
                "1.2",
                "rev-ok",
                "coder-1",
                "queued ok".to_string(),
            )
            .unwrap()
        );
        let ov_final = hub.flow_get_overlay(ws_id);
        let t2_final = ov_final.tasks.iter().find(|t| t.key == "1.2").unwrap();
        assert_eq!(t2_final.reviewer.as_deref(), Some("rev-ok"));
        assert!(t2_final.review_delivered);
        {
            let map = hub.workspaces.lock().unwrap();
            let ws = map.get(&ws_id).unwrap();
            assert_eq!(ws.inboxes.get("rev-ok").map(|q| q.len()), Some(1));
        }

        hub.shutdown_all();
        let _ = fs::remove_dir_all(&base);
    }
}
