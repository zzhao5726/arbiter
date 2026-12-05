use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use arbiter_git::{
    ActiveMergeSession, ChangedFile, ConflictSide, FileChangeKind, FileDiff, GitCommitEntry,
    MergeDirection, MergeOutcome, RepoBranchCatalog, RepoDiffGroup, RepoGitStatus,
    ThreeWayMergeModel, WorkspaceRepoTarget, abort_merge, abort_merge_session,
    cherry_pick_commit, cleanup_merge_lease,
    cleanup_orphan_merge_worktrees, collect_workspace_commits, collect_workspace_git_statuses,
    commit_selected_changes, compute_commit_file_diff, compute_file_diff,
    compute_unpushed_file_diff, delete_local_branch, delete_remote_branch, diffs_from_statuses,
    discard_file_changes, finalize_merge_session, format_review_comment, has_stash_entries,
    has_uncommitted_changes, is_unmerged_branch_error, is_working_tree_dirty, list_commit_files,
    list_repo_branches_all, pull_repo, push_repo,
    read_three_way_contents, refresh_conflict_entries, resolve_conflict_use_side,
    resolve_workspace_repo_targets, revert_commit, soft_reset_head_one, stage_working_file,
    stash_pop, stash_push, stash_working_tree, start_pull_into_current, start_push_to_target,
    write_and_stage_resolved_file,
};
use arbiter_index::{
    DocumentSymbolNode, FileOutlineItem, HierarchyGutterMark, HierarchyMarkKind, IndexedFile,
    JavaBackendKind, JavaLspConfig, JavaLspEnvStatus, JavaRuntimeConfig, LanguageProbeStatus,
    LspInstallAction, LspInstallSource, LspLangId, LspManager, LspPhase, LspTargetUri,
    MultiLspConfig, NavAction, NavCandidate, NavResolution, ProjectBaseIndex, SharedLspManager,
    SymbolDef, WorkspaceIndexView, WorktreeOverlayIndex, compute_overlay_fingerprint,
    compute_project_fingerprint, detect_install_source_for_path, detect_lsp_language_id,
    extract_file_outline, java_ee_name_for_major, load_cached_base_index,
    load_cached_overlay_index, load_java_lsp_config, load_multi_lsp_config, lsp_managed_bin_dirs,
    lsp_managed_dir_for_lang, normalize_jdk_home, parse_lsp_uri, plan_lsp_install_action,
    probe_all_lsp_languages, probe_java_lsp_env, read_jar_entry, resolve_jdk21_install_cmd,
    resolve_jdtls_install_cmd, resolve_jdtls_upgrade_cmd, save_cached_base_index,
    save_cached_overlay_index, save_java_lsp_config, save_multi_lsp_config, validate_jdk_home,
    validate_jdtls_bin,
};
use arbiter_plugin::{
    AgentQuotaCard, CliProvider, CliVersionStatus, GitRemoteProbeResult, NativeCliSession,
    OpenSpecChangeSummary, OpenSpecCliConfig, OpenSpecCliStatus, OpenSpecStoreEntry,
    OpenSpecWorkspaceSnapshot, ParallelApplyTask, PendingHubChange, PluginHost,
    PluginRenderContext, PromptInjectionConfig, RepoArchiveBranchInput, RepoSpecUnit, UiNode,
    UsageModalTab, UsageRange, UsageSnapshot, WorkspaceArchiveReport,
    archive_openspec_repo_with_branch_and_mr, archive_openspec_workspace_with_branches,
    build_terminal_resume_shell_cmd, builtin_shell_provider,
    collect_local_token_usage, collect_search_paths, compute_change_dir_fingerprint_multi,
    compute_proposal_line_diff, compute_sha256_hex, create_openspec_change_ex,
    delete_native_session, dir_has_openspec, discover_native_sessions,
    extract_chinese_proposal_title, extract_proposal_title_from_file, find_subrepo_change_dir,
    init_openspec_repo, init_unqueried_agent_cards, list_openspec_change_summaries,
    list_openspec_stores, load_cached_cli_version_statuses, load_openspec_cli_config,
    load_openspec_workspace_with_change_id, native_session_exists, parse_proposal_version_header,
    precheck_plan_repos, prepare_openspec_amend_explore_dispatch,
    prepare_openspec_incremental_recompute_dispatch_with_scope,
    prepare_openspec_parallel_apply_dispatch_ex,
    prepare_openspec_plan_bundle_dispatch_with_scope,
    prepare_openspec_proposal_finalize_dispatch,
    prepare_openspec_stage_dispatch_ex_with_scope, CandidateRepoInfo, RepoScopeDispatchContext,
    resolve_subrepo_change_dir,
    probe_and_check_cli_updates, probe_openspec_cli_status, probe_provider_version,
    probe_spec_repo_remote_proposal, query_session_title, query_single_agent_native_quota,
    refresh_env_probe_disk, rename_native_session, repo_has_commits_ahead_of_default,
    resolve_effective_uninstall_cmd,
    resolve_effective_upgrade_cmd, resolve_executable_in_env, resolve_openspec_install_cmd,
    resolve_openspec_uninstall_cmd, resolve_openspec_upgrade_cmd, run_provider_shell_cmd_only,
    run_provider_shell_task, safe_ff_pull_spec_repo, save_openspec_cli_config,
    scan_pending_hub_changes_ex, scan_unmerged_branch_changes_for_root,
    scan_worktree_spec_units_ex, suggest_change_slug,
    sync_proposal_from_git_ref, sync_proposal_to_target_repos,
    amend_explore_summary_file_path, validate_openspec_workspace,
    workspace_session_match_score,
};
use arbiter_swarm::{
    AgentRole, AgentState, FlowCheckItem, FlowCheckKind, FlowCheckStatus, FlowMode, FlowTask,
    IpcServer, ManagedTerminal, ProposalBaseline, RepoScopeSuggestionStatus, RepoTopologyEvent,
    ReviewFinding, StageFlowEvent, StageFlowKind, SwarmHub, SwarmTaskStatus,
    WorkspaceSessionRecord, is_task_blocked, resolve_effective_role_agent,
};
use arbiter_workspace::{
    BranchNamingConfig, ProjectId, ProjectStore, RemoveGuardError, RemoveSubRepoOptions,
    RepoMountPlan, RepoRemoveReadiness, RootProject, SpecHubConfig, SpecHubMode, Workspace,
    WorkspaceId, WorkspaceKind, add_sub_repos, add_sub_repos_ex, arbiter_home,
    create_spec_worktree_workspace, delete_worktree_workspace_with_report,
    inspect_repo_remove_readiness, normalize_user_path, remove_sub_repo_with_options,
};
use gpui_kit::component::input::{
    EditorState, GutterDecoration, GutterDecorationCollection, InputEvent, InputState, Position,
    RangeDecoration, RangeDecorationCollection, RangeDecorationStyle, RopeExt, TextareaState,
};
use gpui_kit::*;
use uuid::Uuid;

use crate::search_replace::{
    MAX_SEARCH_MATCHES, WorkspaceSearchOptions, WorkspaceSearchSummary, build_search_regex,
    replace_in_file, scan_workspace_text,
};
use crate::self_check::sync_arbiter_ctl_binary;
use crate::terminal_view::TerminalView;
use crate::updater::{
    ReleaseChannel, ReleaseCheckResult, UpdateDownloadProgress, UpdaterConfig, check_latest_release,
    current_actual_channel, download_and_install_release, load_updater_config, relaunch_app,
    save_updater_config,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MainTab {
    Swarm,
    Board,
    Code,
    Diff,
    Plugin(String),
}

pub const RAIL_SESSIONS_DEFAULT_LIMIT: usize = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CodeTerminalMode {
    #[default]
    DockedBottom,
    FloatingCorner,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CodeSubMode {
    #[default]
    Files,
    Changes,
    History,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GlobalSearchTab {
    #[default]
    FilesAndSymbols,
    FullText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocPreviewKind {
    Markdown,
    Html,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocViewMode {
    Preview,
    Split,
    Source,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenFileKind {
    Text,
    Image { byte_size: u64 },
    Binary { byte_size: u64 },
}

pub fn is_image_preview_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg"
    )
}

pub fn doc_preview_kind(path: &Path) -> Option<DocPreviewKind> {
    let ext = path.extension().and_then(|s| s.to_str())?;
    if ext.eq_ignore_ascii_case("md")
        || ext.eq_ignore_ascii_case("markdown")
        || ext.eq_ignore_ascii_case("mdx")
    {
        Some(DocPreviewKind::Markdown)
    } else if ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm") {
        Some(DocPreviewKind::Html)
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PeekCategoryFilter {
    #[default]
    All,
    Definitions,
    References,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalLayout {
    Single,
    Dual,
}

/// 看板三主流程子视图（交付与归档解耦为横切阶段交付弹窗与独立归档收尾弹窗）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BoardSubView {
    #[default]
    Requirement, // ① 需求（产品/业务/开发共用）
    Design,      // ② 方案（仅开发）
    Tasks,       // ③ 任务
}

/// 横切「阶段交付弹窗」作用域（按阶段上下文自动预选变动仓库与默认提交模板）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DeliverScope {
    Requirement,
    Design,
    Tasks,
    #[default]
    All,
}

impl DeliverScope {
    /// 从当前看板主 Tab 推导对应的阶段交付作用域
    pub fn from_board_sub_view(view: BoardSubView) -> Self {
        match view {
            BoardSubView::Requirement => Self::Requirement,
            BoardSubView::Design => Self::Design,
            BoardSubView::Tasks => Self::Tasks,
        }
    }

    /// 返回阶段交付作用域的中文展示标签
    pub fn label(self) -> &'static str {
        match self {
            Self::Requirement => "① 需求提案",
            Self::Design => "② 方案文档",
            Self::Tasks => "③ 代码实现",
            Self::All => "全部变动",
        }
    }
}

/// 独立「归档收尾弹窗」步骤与不可逆物理边界阶段
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArchiveConfirmStep {
    /// 归档前完结总览与确认（允许退回 ③ 任务继续修改）
    #[default]
    Overview,
    /// 已执行 OpenSpec 归档 / 推送归档分支 / 创建 MR 等外部不可逆动作
    ArchivedPushed,
}

/// Proposal 基线快照恢复二次确认预览信息
#[derive(Debug, Clone, Default)]
pub struct BaselineRestorePreview {
    pub change_slug: String,
    pub baseline_version: u32,
    pub current_version: u32,
    pub added_lines: usize,
    pub removed_lines: usize,
    pub diff_unified: String,
}

/// 阶段交付弹窗与顶栏角标复用的单仓变动摘要
#[derive(Debug, Clone)]
pub struct DeliverRepoSummary {
    pub repo_name: String,
    pub repo_path: PathBuf,
    pub branch: String,
    pub is_spec_hub: bool,
    pub dirty_cnt: usize,
    pub ahead: usize,
    pub behind: usize,
    pub changed_files: Vec<String>,
    pub spec_change_dir_name: Option<String>,
    pub recommended_for_scope: bool,
}

/// 外部 OpenSpec 规范仓与本地基线 `proposal.md` 漂移检测状态
#[derive(Debug, Clone, Default)]
pub struct ExternalProposalDriftState {
    pub change_slug: String,
    pub spec_root: PathBuf,
    pub local_drifted: bool,
    pub remote_probe: Option<GitRemoteProbeResult>,
    pub baseline_version: u32,
    pub current_version: u32,
    pub diff_unified: String,
    pub added_lines: usize,
    pub removed_lines: usize,
    pub diff_source_label: String,
    pub checked_at: i64,
}

/// OpenSpec 轻量阶段派发态（替代已移除的 STAGE-* 虚拟任务）
#[derive(Debug, Clone, Default)]
pub struct OpenSpecDispatchState {
    pub active_phase: Option<String>,
    pub target_agent: Option<String>,
    #[allow(dead_code)]
    pub dispatched_at: i64,
    pub explore_proposal_version: Option<u32>,
    pub explore_proposal_sha256: Option<String>,
    pub explore_summary_path: Option<PathBuf>,
}

/// OpenSpec 校验报告缓存状态（包含目录指纹与过期标记）
#[derive(Debug, Clone)]
pub struct ValidateReportState {
    pub ok: bool,
    pub report: String,
    pub fingerprint: u64,
    pub stale: bool,
}

/// 统一「+ 新建需求」弹窗工作模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NewRequirementMode {
    #[default]
    Incubate, // 探索孵化
    DirectChange, // 直接建变更
}

/// 孵化编辑器视图模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiscoveryEditorViewMode {
    #[default]
    Edit,
    Split,
    Preview,
}

/// 工作区文件/目录待确认删除目标
#[derive(Debug, Clone)]
pub struct PendingDeleteFsTarget {
    pub path: PathBuf,
    pub rel_display: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub child_count: usize,
    pub dirty_open_tabs: Vec<PathBuf>,
    pub trash_failed_err: Option<String>,
}

/// 文件树就地行内新建状态
pub struct InlineCreateState {
    pub parent_dir: PathBuf,
    pub is_dir: bool,
    pub input: Entity<InputState>,
    pub error_msg: Option<String>,
    pub submitting: bool,
}

/// 看板派发终端角色目标
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardDispatchRole {
    Planner,
    Implementer,
    Reviewer,
}

/// 强制删除未清理 Worktree 的二次确认弹窗数据
#[derive(Debug, Clone)]
pub struct ForceDeleteWorkspacePrompt {
    pub ws_id: WorkspaceId,
    pub ws_name: String,
    pub summary: String,
    pub dirty_files: Vec<String>,
    pub untracked_files: Vec<String>,
    pub unpushed_commits: usize,
    pub leftover_files: Vec<String>,
}

/// 三栏合并中单个冲突块的可视化决策动作
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreeWayChunkOp {
    AcceptLeft,
    AcceptRight,
    AcceptBothLeftFirst,
    AcceptBothRightFirst,
    IgnoreLeft,
    IgnoreRight,
}

/// IDEA 两层冲突解决器当前层级
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeResolverLayer {
    FileList,
    ThreeWayEditor { rel_path: String },
}

/// IDEA 两层冲突解决器与原生 AI 终端合并状态机
#[derive(Debug, Clone)]
pub struct MergeResolverState {
    pub session: ActiveMergeSession,
    pub layer: MergeResolverLayer,
    pub selected_rel_path: Option<String>,
    pub three_way_model: Option<ThreeWayMergeModel>,
    pub active_chunk_id: Option<usize>,
    pub show_base_pane: bool,
    pub loading_file: bool,
    pub busy_label: Option<String>,
    pub error: Option<String>,
    pub ai_dispatched: bool,
    pub ai_target_agent: Option<String>,
    pub resolved_lang: String,
    pub has_common_base: bool,
}

/// 多仓分支批量合并模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GitOpsBatchMode {
    #[default]
    UnifiedRemote,
    PerRepo,
}

/// 分支管理弹窗待确认删除目标
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingDeleteBranchTarget {
    Local {
        repo_name: String,
        branch: String,
    },
    Remote {
        repo_name: String,
        remote: String,
        branch: String,
    },
    UnifiedRemote {
        repos: Vec<String>,
        remote: String,
        branch: String,
    },
}

/// 分支管理弹窗待确认删除状态（支持未合并时原地升级为 `-D` 强删）
#[derive(Debug, Clone)]
pub struct PendingDeleteBranch {
    pub target: PendingDeleteBranchTarget,
    pub needs_force: bool,
    pub last_error: Option<String>,
}

/// 单仓合并计划（跨仓切换保持已选目标与勾选态）
#[derive(Debug, Clone, Default)]
pub struct RepoMergePlan {
    pub enabled: bool,
    pub remote: Option<String>,
    pub branch: Option<String>,
}

/// 批量合并队列中的单个仓库执行项
#[derive(Debug, Clone)]
pub struct BatchMergeQueueItem {
    pub repo_name: String,
    pub direction: MergeDirection,
    pub remote: Option<String>,
    pub branch: String,
}

/// 批量合并逐仓执行结果状态
#[derive(Debug, Clone)]
pub enum BatchMergeOutcomeStatus {
    Merged(String),
    Skipped(String),
    Aborted(String),
    Failed(String),
}

/// 串行批量分支合并队列状态（遇到冲突暂停并衔接两层冲突解决器）
#[derive(Debug, Clone)]
pub struct BatchMergeQueueState {
    pub total: usize,
    pub current_index: usize,
    pub current_repo: Option<String>,
    #[allow(dead_code)]
    pub direction: MergeDirection,
    pub pending: VecDeque<BatchMergeQueueItem>,
    pub results: Vec<(String, BatchMergeOutcomeStatus)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CliFilterTab {
    #[default]
    All,
    Installed,
    NotInstalled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameTarget {
    Project {
        id: ProjectId,
        current_name: String,
    },
    Workspace {
        id: WorkspaceId,
        current_name: String,
        current_prompt: String,
    },
    Terminal {
        ws_id: WorkspaceId,
        agent_name: String,
        current_title: String,
        has_custom: bool,
    },
    NativeSession {
        provider_id: String,
        session_id: String,
        cwd: Option<PathBuf>,
        current_title: String,
        reopen_sessions_modal: bool,
    },
    File {
        path: PathBuf,
        current_name: String,
    },
}

/// 左侧边栏工作空间下的会话统一条目（合并运行中终端、持久认领会话与原生历史会话）
#[derive(Debug, Clone)]
pub struct RailSessionEntry {
    pub project_id: ProjectId,
    pub ws_id: WorkspaceId,
    pub provider_id: String,
    pub provider_name: String,
    pub session_id: Option<String>,
    pub live_agent_name: Option<String>,
    pub live_state: Option<AgentState>,
    pub has_custom_title: bool,
    pub title: String,
    pub cwd: PathBuf,
    pub extra_dirs: Vec<PathBuf>,
    pub sort_ts: u64,
}

impl RailSessionEntry {
    pub fn selection_key(&self) -> String {
        if let Some(sid) = &self.session_id {
            format!("{}::sid::{}::{sid}", self.ws_id, self.provider_id)
        } else {
            format!(
                "{}::live::{}",
                self.ws_id,
                self.live_agent_name.as_deref().unwrap_or(&self.title)
            )
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardSessionChoice {
    /// 兼容旧版「跟随角色」占位（运行时等价于新建首选 AI 会话）
    #[allow(dead_code)]
    FollowRole,
    /// 派发给当前工作区指定的存活 AI 终端（agent_name）
    Existing(String),
    /// 新建干净会话（None 使用当前默认 AI CLI；Some(pid) 使用指定 CLI）
    NewSession(Option<String>),
}

impl Default for BoardSessionChoice {
    fn default() -> Self {
        Self::NewSession(None)
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DiscoveryRecord {
    pub id: String,
    #[allow(dead_code)]
    pub created_at: u64,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub attachments: Vec<PathBuf>,
    #[serde(default)]
    pub agent_name: String,
    #[allow(dead_code)]
    #[serde(default)]
    pub prompt_file: Option<PathBuf>,
    #[serde(default)]
    pub dir_path: Option<PathBuf>,
    #[serde(default)]
    pub promoted_change: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub final_title: Option<String>,
    #[serde(default)]
    pub final_summary: Option<String>,
    #[serde(default)]
    pub suggested_slug: Option<String>,
    #[serde(default)]
    pub result_file: Option<PathBuf>,
    #[serde(default)]
    pub updated_at: Option<u64>,
}

fn discovery_history_path(ws_id: WorkspaceId) -> PathBuf {
    arbiter_home()
        .join("workspaces")
        .join(ws_id.to_string())
        .join("discoveries.json")
}

fn discovery_dir_name_for_id(id: &str) -> String {
    let suffix = id.strip_prefix("disc-").unwrap_or(id);
    format!("discovery-{suffix}")
}

fn remove_amend_dir_checked(prompts_root: &Path, dir: &Path) {
    let Some(name) = dir.file_name().and_then(|s| s.to_str()) else {
        return;
    };
    if !name.starts_with("amend-") {
        return;
    }
    let Ok(canon_root) = fs::canonicalize(prompts_root) else {
        return;
    };
    let Some(parent) = dir.parent() else {
        return;
    };
    if fs::canonicalize(parent).ok().as_ref() != Some(&canon_root) {
        return;
    }
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return;
    };
    if meta.file_type().is_symlink() {
        let _ = fs::remove_file(dir);
    } else if meta.is_dir() {
        let _ = fs::remove_dir_all(dir);
    }
}

fn remove_discovery_dir_checked(prompts_root: &Path, dir: &Path) {
    let Some(name) = dir.file_name().and_then(|s| s.to_str()) else {
        return;
    };
    if !name.starts_with("discovery-") {
        return;
    }
    let Ok(canon_root) = fs::canonicalize(prompts_root) else {
        return;
    };
    let Some(parent) = dir.parent() else {
        return;
    };
    if fs::canonicalize(parent).ok().as_ref() != Some(&canon_root) {
        return;
    }
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return;
    };
    if meta.file_type().is_symlink() {
        let _ = fs::remove_file(dir);
    } else if meta.is_dir() {
        let _ = fs::remove_dir_all(dir);
    }
}

pub(crate) fn remove_discovery_storage(ws_id: WorkspaceId, rec: &DiscoveryRecord) {
    let prompts_root = ArbiterApp::discovery_prompts_root(ws_id);
    let Ok(canon_root) = fs::canonicalize(&prompts_root) else {
        return;
    };
    if let Some(dir) = &rec.dir_path {
        remove_discovery_dir_checked(&prompts_root, dir);
        return;
    }
    if let Some(pf) = &rec.prompt_file
        && let Some(name) = pf.file_name().and_then(|s| s.to_str())
        && name.starts_with("discovery-")
        && name.ends_with(".md")
        && pf
            .parent()
            .and_then(|p| fs::canonicalize(p).ok())
            .as_ref()
            == Some(&canon_root)
        && let Ok(meta) = fs::symlink_metadata(pf)
        && (meta.file_type().is_symlink() || meta.is_file())
    {
        let _ = fs::remove_file(pf);
    }
}

pub(crate) fn cleanup_orphan_discovery_storage(
    ws_id: WorkspaceId,
    retained: &[DiscoveryRecord],
    active_draft_dir: Option<&Path>,
) {
    let prompts_root = ArbiterApp::discovery_prompts_root(ws_id);
    let Ok(canon_root) = fs::canonicalize(&prompts_root) else {
        return;
    };
    let mut keep_paths: HashSet<PathBuf> = HashSet::new();
    let mut keep_path = |p: &Path| {
        keep_paths.insert(p.to_path_buf());
        if let Ok(cp) = fs::canonicalize(p) {
            keep_paths.insert(cp);
        }
    };
    for rec in retained {
        if let Some(d) = &rec.dir_path {
            keep_path(d);
        }
        if let Some(pf) = &rec.prompt_file {
            keep_path(pf);
            if let Some(parent) = pf.parent()
                && parent
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|n| n.starts_with("discovery-"))
            {
                keep_path(parent);
            }
        }
    }
    if let Some(active) = active_draft_dir {
        keep_path(active);
    }

    let Ok(entries) = fs::read_dir(&canon_root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !name.starts_with("discovery-") {
            continue;
        }
        let is_kept = keep_paths.contains(&path)
            || fs::canonicalize(&path)
                .ok()
                .is_some_and(|cp| keep_paths.contains(&cp));
        if is_kept {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            let _ = fs::remove_file(&path);
        } else if ft.is_dir() {
            let _ = fs::remove_dir_all(&path);
        } else if ft.is_file() && name.ends_with(".md") {
            let _ = fs::remove_file(&path);
        }
    }
}

fn load_discovery_history_disk(ws_id: WorkspaceId) -> Vec<DiscoveryRecord> {
    let path = discovery_history_path(ws_id);
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<DiscoveryRecord>>(&raw).unwrap_or_default()
}

fn save_discovery_history_disk(
    ws_id: WorkspaceId,
    records: &[DiscoveryRecord],
    active_draft_dir: Option<&Path>,
) {
    let path = discovery_history_path(ws_id);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if records.len() > 30 {
        for evicted in &records[30..] {
            remove_discovery_storage(ws_id, evicted);
        }
    }
    let retained_count = records.len().min(30);
    let trimmed: Vec<&DiscoveryRecord> = records.iter().take(retained_count).collect();
    if let Ok(json) = serde_json::to_string_pretty(&trimmed) {
        let _ = fs::write(path, json);
    }
    cleanup_orphan_discovery_storage(ws_id, &records[..retained_count], active_draft_dir);
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct EditorPrefsConfig {
    #[serde(default = "default_auto_save_true")]
    auto_save: bool,
}

fn default_auto_save_true() -> bool {
    true
}

impl Default for EditorPrefsConfig {
    fn default() -> Self {
        Self { auto_save: true }
    }
}

fn load_editor_auto_save(home: &Path) -> bool {
    let path = home.join("editor.json");
    let Ok(raw) = fs::read_to_string(path) else {
        return true;
    };
    serde_json::from_str::<EditorPrefsConfig>(&raw)
        .map(|c| c.auto_save)
        .unwrap_or(true)
}

fn save_editor_auto_save(home: &Path, auto_save: bool) {
    let _ = fs::create_dir_all(home);
    let cfg = EditorPrefsConfig { auto_save };
    if let Ok(json) = serde_json::to_string_pretty(&cfg) {
        let _ = fs::write(home.join("editor.json"), json);
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct WorkspaceGitCacheFile {
    #[serde(default)]
    statuses: Vec<RepoGitStatus>,
    #[serde(default)]
    diffs: Vec<RepoDiffGroup>,
}

fn ws_git_cache_path(home: &Path, ws_id: WorkspaceId) -> PathBuf {
    home.join("workspaces")
        .join(ws_id.to_string())
        .join("git_cache.json")
}

fn load_ws_git_cache(path: &Path) -> Option<(Vec<RepoGitStatus>, Vec<RepoDiffGroup>)> {
    let bytes = fs::read(path).ok()?;
    let cached: WorkspaceGitCacheFile = serde_json::from_slice(&bytes).ok()?;
    Some((cached.statuses, cached.diffs))
}

fn save_ws_git_cache(path: &Path, statuses: &[RepoGitStatus], diffs: &[RepoDiffGroup]) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    #[derive(serde::Serialize)]
    struct WriteRef<'a> {
        statuses: &'a [RepoGitStatus],
        diffs: &'a [RepoDiffGroup],
    }
    let tmp = path.with_extension("json.tmp");
    if let Ok(bytes) = serde_json::to_vec(&WriteRef { statuses, diffs })
        && fs::write(&tmp, bytes).is_ok()
    {
        let _ = fs::rename(&tmp, path);
    }
}

pub(crate) fn project_base_cache_path(home: &Path, project_id: ProjectId) -> PathBuf {
    home.join("cache")
        .join("index")
        .join(format!("base_v2_{project_id}.json"))
}

pub(crate) fn workspace_overlay_cache_path(home: &Path, ws_id: WorkspaceId) -> PathBuf {
    home.join("cache")
        .join("index")
        .join(format!("overlay_v2_{ws_id}.json"))
}

fn cleanup_legacy_index_caches(home: &Path) {
    let dir = home.join("cache").join("index");
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let is_legacy_base = name.starts_with("base_") && !name.starts_with("base_v2_");
        let is_legacy_overlay = name.starts_with("overlay_") && !name.starts_with("overlay_v2_");
        if (is_legacy_base || is_legacy_overlay) && name.ends_with(".json") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[derive(Debug, Clone)]
pub struct NavEntry {
    pub path: PathBuf,
    pub virtual_uri: Option<String>,
    pub line: u32,
    pub col: u32,
    pub readonly: bool,
}

#[derive(Debug, Clone)]
pub struct JumpChooserState {
    pub title: String,
    #[allow(dead_code)]
    pub action: NavAction,
    #[allow(dead_code)]
    pub origin_file: PathBuf,
    pub candidates: Vec<NavCandidate>,
    pub selected_idx: usize,
}

/// 代码区已打开文件标签页（记录独立草稿、修改状态、光标与文档预览模式）
#[derive(Debug, Clone)]
pub struct OpenFileTab {
    pub path: PathBuf,
    pub virtual_uri: Option<String>,
    pub kind: OpenFileKind,
    pub readonly: bool,
    pub disk_content: String,
    pub draft_content: Option<String>,
    pub dirty: bool,
    pub cursor_line: u32,
    pub cursor_col: u32,
    pub doc_view_mode: DocViewMode,
}

/// 独立 LSP 管理中心卸载二次确认上下文
#[derive(Debug, Clone)]
pub struct PendingLspUninstall {
    pub lang_id: LspLangId,
    pub display_name: String,
    pub source_label: String,
    pub target_path: String,
    pub command_preview: String,
    pub exec_cmd: String,
}

/// Worktree 子仓卸载前仅存在生成规划文档的二次确认上下文
#[derive(Debug, Clone)]
pub struct PendingRepoRemoveConfirm {
    pub ws_id: WorkspaceId,
    pub repo_name: String,
    pub convert_to_ref: bool,
    pub suggestion_id: Option<String>,
    pub files: Vec<String>,
    pub change_rel_dir: String,
    pub resume_after_done: bool,
    pub source_agent: Option<String>,
}

/// 规划前本地静态预检命中未挂载非参考候选仓的确认条状态
#[derive(Debug, Clone)]
pub struct PlanPrecheckPrompt {
    pub ws_id: WorkspaceId,
    pub candidates: Vec<CandidateRepoInfo>,
    pub selected_repos: HashSet<String>,
    pub user_brief: Option<String>,
}

/// 全局应用实体状态（由 ArbiterApp 唯一持有并与后台线程协同）
pub struct ArbiterApp {
    pub store: Arc<Mutex<ProjectStore>>,
    pub hub: Arc<SwarmHub>,
    pub _ipc: IpcServer,
    pub plugin_host: Arc<PluginHost>,
    pub lsp: SharedLspManager,
    pub multi_lsp_config: MultiLspConfig,
    pub lsp_doc_versions: HashMap<PathBuf, i32>,
    pub lsp_synced_doc_versions: HashMap<PathBuf, i32>,
    pub lsp_did_change_seq: HashMap<PathBuf, u64>,
    pub light_index_last_used_at: Option<Instant>,
    pub light_index_gen: u64,

    pub base_indexes: HashMap<ProjectId, Arc<ProjectBaseIndex>>,
    pub overlay_indexes: HashMap<WorkspaceId, Arc<WorktreeOverlayIndex>>,
    pub indexing_projects: HashSet<ProjectId>,
    pub empty_index: ProjectBaseIndex,

    pub active_project_id: Option<ProjectId>,
    pub active_workspace_id: Option<WorkspaceId>,
    pub active_tab: MainTab,
    pub sidebar_collapsed: bool,
    pub code_tree_collapsed: bool,
    pub code_terminal_open: bool,
    pub code_terminal_mode: CodeTerminalMode,
    pub code_term_tabs_scroll: ScrollHandle,
    pub code_term_last_scrolled: Option<(WorkspaceId, String)>,
    pub floating_term_size: (f32, f32),
    pub floating_term_offset: (f32, f32),
    pub active_floating_term_resize: Option<(Point<Pixels>, (f32, f32))>,
    pub active_floating_term_drag: Option<(Point<Pixels>, (f32, f32), bool)>,
    pub suppress_next_pill_click: bool,
    pub diff_list_collapsed: bool,
    /// 通用分组折叠集合（Worktree 子仓节点、Workspace 根项目、Diff 仓库分组等）
    pub collapsed_groups: HashSet<String>,
    /// RootProject 只读参考区展开的工作区集合（默认收起避免大量子仓刷屏）
    pub expanded_ro_ref: HashSet<WorkspaceId>,
    /// 浮动框/模态框动态宽高（支持右下角拖拽调整大小）
    pub box_sizes: HashMap<&'static str, (f32, f32)>,
    pub active_box_resize: Option<(&'static str, Point<Pixels>, (f32, f32), (f32, f32))>,

    // 侧边栏与全局弹窗
    pub show_add_project: bool,
    pub add_project_input: Entity<InputState>,
    pub show_new_workspace: bool,
    pub new_ws_name_input: Entity<InputState>,
    pub new_ws_prompt_input: Entity<TextareaState>,
    pub new_ws_is_worktree: bool,
    pub new_ws_branch_input: Entity<InputState>,
    pub new_ws_repo_filter_input: Entity<InputState>,
    pub new_ws_branch_filter_input: Entity<InputState>,
    pub new_ws_selected_repos: HashSet<String>,
    pub new_ws_primary_repo: Option<String>,
    pub new_ws_ref_repos: HashSet<String>,
    pub new_ws_repo_base_overrides: HashMap<String, String>,
    pub new_ws_repo_branches_cache: HashMap<PathBuf, (Vec<String>, Vec<String>)>,
    pub new_ws_repo_branches_loading: HashSet<PathBuf>,
    pub new_ws_bind_openspec: bool,
    pub new_ws_change_id_input: Entity<InputState>,
    pub new_ws_change_desc_input: Entity<TextareaState>,
    pub board_change_filter_input: Entity<InputState>,
    pub rail_pending_filter_input: Entity<InputState>,
    pub new_ws_from_pending_slug: Option<String>,
    pub new_ws_include_spec_hub: bool,
    pub rename_target: Option<RenameTarget>,
    pub rename_input: Entity<InputState>,
    pub ws_prompt_edit_input: Entity<TextareaState>,

    // 项目级协同与规范配置弹窗
    pub show_project_spec_settings: bool,
    pub spec_settings_project_id: Option<ProjectId>,
    pub spec_settings_hub_path_input: Entity<InputState>,
    pub spec_settings_hub_repo_name: Option<String>,
    pub spec_settings_hub_mode: SpecHubMode,
    pub spec_settings_hub_branch_tpl_input: Entity<InputState>,
    pub spec_settings_code_branch_tpl_input: Entity<InputState>,
    pub spec_settings_commit_tpl_input: Entity<InputState>,

    // OpenSpec CLI 核心引擎生命周期管理
    pub openspec_cli_status: Option<OpenSpecCliStatus>,
    pub openspec_cli_config: OpenSpecCliConfig,
    pub openspec_cli_checking: bool,
    pub openspec_cli_show_custom: bool,
    pub openspec_install_cmd_input: Entity<InputState>,
    pub openspec_upgrade_cmd_input: Entity<InputState>,
    pub openspec_uninstall_cmd_input: Entity<InputState>,
    pub openspec_registry_input: Entity<InputState>,

    // Java 语义引擎（jdtls + JDK）与独立 LSP 服务管理中心
    pub show_lsp_settings: bool,
    pub java_lsp_config: JavaLspConfig,
    pub java_lsp_status: Option<JavaLspEnvStatus>,
    pub java_lsp_checking: bool,
    pub lsp_probe_statuses: Vec<LanguageProbeStatus>,
    pub lsp_toolbar_menu_open: bool,
    pub lsp_diag_expanded: bool,
    pub lsp_task_busy: Option<(String, String)>,
    pub lsp_task_log: Option<(bool, String, String)>,
    pub lsp_last_failed_cmd: Option<(String, String)>,
    pub pending_uninstall_lsp: Option<PendingLspUninstall>,
    pub lsp_custom_cmd_inputs: HashMap<LspLangId, Entity<InputState>>,
    pub lsp_custom_args_inputs: HashMap<LspLangId, Entity<InputState>>,
    pub lsp_root_markers_inputs: HashMap<LspLangId, Entity<InputState>>,
    pub lsp_java_custom_cmd_input: Entity<InputState>,
    pub lsp_lombok_jar_input: Entity<InputState>,
    pub lsp_java_runtime_path_input: Entity<InputState>,

    // 左侧多需求 Worktree 树缓存
    pub rail_pending_changes: HashMap<ProjectId, Vec<PendingHubChange>>,
    pub pending_specs_modal_project_id: Option<ProjectId>,
    pub rail_worktree_spec_units: HashMap<WorkspaceId, Vec<RepoSpecUnit>>,
    pub rail_spec_scanning: bool,

    // CLI 配置管理弹窗
    pub show_cli_settings: bool,
    pub show_cli_edit_modal: bool,
    pub cli_editing_id: Option<String>,
    pub cli_id_input: Entity<InputState>,
    pub cli_name_input: Entity<InputState>,
    pub cli_bin_input: Entity<InputState>,
    pub cli_args_input: Entity<InputState>,
    pub cli_req_env_input: Entity<InputState>,
    pub cli_env_pairs_input: Entity<InputState>,
    pub cli_install_cmd_input: Entity<InputState>,
    pub cli_upgrade_cmd_input: Entity<InputState>,
    pub cli_uninstall_cmd_input: Entity<InputState>,
    pub cli_bin_pending: Option<String>,
    pub cli_filter_tab: CliFilterTab,
    pub cli_versions: HashMap<String, String>,
    pub cli_version_statuses: HashMap<String, CliVersionStatus>,
    pub cli_checking_updates: bool,
    pub cli_task_busy: Option<(String, String)>,
    pub cli_task_log: Option<(bool, String, String)>,
    pub cli_last_failed_cmd: Option<(String, String)>,
    pub pending_uninstall_cli: Option<(String, String, String)>,

    // AI 用量与套餐余量弹窗（用量统计保持自动扫描；套餐余量严格点击单卡片按需查询）
    pub show_usage_modal: bool,
    pub usage_tab: UsageModalTab,
    pub usage_range: UsageRange,
    pub usage_only_current_ws: bool,
    pub usage_loading: bool,
    pub usage_refreshing_agents: HashSet<String>,
    pub usage_snapshot: Option<UsageSnapshot>,
    pub agent_quota_cards: Vec<AgentQuotaCard>,

    pub show_global_search: bool,
    pub global_search_tab: GlobalSearchTab,
    pub search_input: Entity<InputState>,
    pub search_files: Vec<IndexedFile>,
    pub search_defs: Vec<SymbolDef>,
    pub search_selected_idx: usize,

    // Swarm 多终端协同状态与全宽 SpecFlow 看板
    pub active_terminal: Option<String>,
    pub ws_active_terminal_cache: HashMap<WorkspaceId, String>,
    pub ws_terminal_layout_cache: HashMap<WorkspaceId, (TerminalLayout, Option<(String, String)>)>,
    pub pending_ws_terminal_focus: Option<(WorkspaceId, String)>,
    pub terminal_layout: TerminalLayout,
    pub selected_provider_id: String,
    pub collab_pair_names: Option<(String, String)>,
    pub terminal_focus_handles: HashMap<(WorkspaceId, String), FocusHandle>,
    pub terminal_views: HashMap<(WorkspaceId, String), Entity<TerminalView>>,
    pub show_timeline: bool,
    pub show_swarm_timeline_fold: bool,
    pub last_seen_spec_seq: u64,
    pub last_seen_repo_seq: u64,
    pub busy_repo_ops: HashSet<(WorkspaceId, String)>,
    pub pending_paused_resume_workspaces: HashMap<WorkspaceId, (Option<String>, Option<AnyWindowHandle>)>,
    pub paused_planning_resume_in_flight: HashSet<WorkspaceId>,
    pub pending_repo_remove_confirm: Option<PendingRepoRemoveConfirm>,
    pub plan_precheck_prompt: Option<PlanPrecheckPrompt>,
    pub show_design_repo_adjust_popover: bool,
    pub openspec_snapshot: Option<OpenSpecWorkspaceSnapshot>,
    pub openspec_loading: bool,
    pub openspec_selected_root: Option<PathBuf>,
    pub openspec_selected_change: Option<String>,
    pub openspec_stores: Vec<OpenSpecStoreEntry>,
    pub board_validate_reports: HashMap<WorkspaceId, ValidateReportState>,
    pub board_dispatch_state: HashMap<WorkspaceId, OpenSpecDispatchState>,
    pub board_apply_dispatch_state: HashMap<WorkspaceId, OpenSpecDispatchState>,
    last_tasks_poll_hash: HashMap<WorkspaceId, u64>,
    pub board_sub_view: BoardSubView,
    pub tasks_checks_expanded: bool,
    pub stage_history_expanded: bool,
    pub stage_action_menu_open: bool,
    pub show_deliver_modal: bool,
    pub deliver_modal_scope: DeliverScope,
    pub deliver_modal_checks_expanded: bool,
    pub deliver_selected_repos: HashSet<String>,
    deliver_pending_commit_prefill: HashMap<String, String>,
    deliver_last_auto_commit_msgs: HashMap<String, String>,
    pub show_archive_modal: bool,
    pub archive_modal_confirm_step: ArchiveConfirmStep,
    pub archive_irreversible_executed: bool,
    pub show_baseline_restore_confirm: bool,
    pub baseline_restore_preview: Option<BaselineRestorePreview>,
    pub board_group_filter: Option<String>,
    pub board_assignee_filter: Option<String>,
    pub board_selected_task_key: Option<String>,
    pub board_reject_input: Entity<InputState>,
    pub board_new_task_input: Entity<InputState>,
    pub board_new_task_group_input: Entity<InputState>,
    pub board_show_new_task: bool,
    pub board_editing_task_key: Option<String>,
    pub board_edit_task_input: Entity<InputState>,
    pub show_new_req_modal: bool,
    pub new_req_mode: NewRequirementMode,
    pub new_req_selected_spec_root: Option<PathBuf>,
    pub promoting_discovery_id: Option<String>,
    pub board_quick_slug_input: Entity<InputState>,
    pub board_quick_mode: FlowMode,
    pub board_selected_artifact_id: Option<String>,
    pub board_selected_artifact_file: Option<PathBuf>,
    pub board_overview_changes: Vec<OpenSpecChangeSummary>,
    pub show_amend_modal: bool,
    pub amend_modal_input: Entity<EditorState>,
    pub amend_draft_has_text: bool,
    pub amend_modal_attachments: Vec<PathBuf>,
    pub amend_modal_view_mode: DiscoveryEditorViewMode,
    pub active_amend_draft_id: Option<String>,
    pub amend_modal_two_phase: bool,
    pub attachment_image_preview: Option<PathBuf>,
    last_brief_paste_at: Option<std::time::Instant>,
    pub external_proposal_drift: Option<ExternalProposalDriftState>,
    pub external_drift_probing: bool,
    pub show_external_drift_diff_modal: bool,
    pub show_full_regenerate_confirm_modal: bool,
    pub board_design_regen_menu_open: bool,
    pub board_tasks_group_dropdown_open: bool,
    pub board_discovery_input: Entity<EditorState>,
    discovery_draft_has_text: bool,
    pub board_discovery_attachments: Vec<PathBuf>,
    pub board_discovery_view_mode: DiscoveryEditorViewMode,
    pub board_discovery_session: BoardSessionChoice,
    pub board_discovery_history: HashMap<WorkspaceId, Vec<DiscoveryRecord>>,
    pub board_discovery_selected_id: Option<String>,
    pub active_discovery_draft_id: Option<String>,
    pub confirming_delete_discovery_id: Option<String>,
    pub confirming_clear_discovery_history: bool,
    pub board_dispatch_session: HashMap<WorkspaceId, BoardSessionChoice>,
    pub amend_explore_session_choice: Option<BoardSessionChoice>,
    pub confirming_manual_complete_task: Option<(String, Vec<String>)>,
    pub mermaid_lightbox: Option<crate::mermaid_plugin::MermaidLightboxState>,
    pub check_new_name_input: Entity<InputState>,
    pub check_new_cmd_input: Entity<InputState>,
    pub check_new_kind: FlowCheckKind,
    pub check_new_repo: Option<String>,
    pub running_check_ids: HashSet<String>,
    pub ship_commit_inputs: HashMap<String, Entity<InputState>>,
    pub last_archive_report: Option<WorkspaceArchiveReport>,
    pub force_delete_ws_confirm: Option<ForceDeleteWorkspacePrompt>,
    pub busy_git_repos: HashSet<String>,
    pub busy_archive_ws: HashSet<WorkspaceId>,
    pub busy_delete_ws: HashSet<WorkspaceId>,
    pub busy_validate_ws: HashSet<WorkspaceId>,
    pub busy_merge_ops: bool,
    pub diff_reject_task_key: Option<String>,

    // Code 阅读与 AST 跳转状态
    pub code_sub_mode: CodeSubMode,
    pub doc_view_mode: DocViewMode,
    pub review_target: Option<String>,
    pub code_editor: Entity<EditorState>,
    pub editor_jump_ranges: RangeDecorationCollection,
    pub editor_search_ranges: RangeDecorationCollection,
    pub editor_jump_gutters: GutterDecorationCollection,
    pub editor_hierarchy_gutters: GutterDecorationCollection,
    pub highlighted_jump_line: Option<(u32, u32)>,
    pub jump_chooser: Option<JumpChooserState>,
    pub file_outline_open: bool,
    pub file_outline_filter_input: Entity<InputState>,
    pub file_outline_items: Vec<FileOutlineItem>,
    pub file_outline_selected: usize,
    pub current_file_hierarchy_marks: Vec<HierarchyGutterMark>,
    pub nav_request_seq: u64,
    pub lsp_attaching: bool,
    pub usages_loading: bool,
    pub file_find_open: bool,
    pub file_replace_open: bool,
    pub file_find_input: Entity<InputState>,
    pub file_replace_input: Entity<InputState>,
    pub file_find_case_sensitive: bool,
    pub file_find_whole_word: bool,
    pub file_find_use_regex: bool,
    pub file_find_matches: Vec<(usize, usize)>,
    pub file_find_active_idx: usize,
    pub file_find_error: Option<String>,
    pub editor_auto_save: bool,
    pub auto_save_seq: u64,
    pub current_file: Option<PathBuf>,
    pub current_virtual_uri: Option<String>,
    pub current_file_kind: OpenFileKind,
    pub current_file_readonly: bool,
    pub current_lang: String,
    pub open_files: Vec<OpenFileTab>,
    pub ws_open_files_cache: HashMap<WorkspaceId, (Vec<OpenFileTab>, Option<PathBuf>)>,
    pub pending_ws_file_restore: Option<Option<PathBuf>>,
    pub expanded_dirs: HashSet<PathBuf>,
    pub selected_tree_dir: Option<PathBuf>,
    pub inline_create: Option<InlineCreateState>,
    inline_create_sub: Option<Subscription>,
    pub pending_delete_fs_target: Option<PendingDeleteFsTarget>,
    pub show_repo_mount_panel: bool,
    pub nav_history: Vec<NavEntry>,
    pub nav_cursor: usize,
    pub inline_peek: Option<crate::inline_peek::InlinePeekState>,
    pub inline_peek_focus: FocusHandle,
    pub inline_peek_gen: u64,
    pub peek_category_filter: PeekCategoryFilter,
    pub peek_include_candidates: bool,
    pub symbol_search: Option<crate::symbol_nav::SymbolSearchState>,
    pub symbol_search_gen: u64,
    pub symbol_search_input: Entity<InputState>,
    pub breadcrumbs: crate::symbol_nav::BreadcrumbsState,
    pub doc_symbol_cache: HashMap<PathBuf, (i32, Vec<DocumentSymbolNode>)>,
    pub code_comment_input: Entity<InputState>,
    pub ws_search_query_input: Entity<InputState>,
    pub ws_search_replace_input: Entity<InputState>,
    pub ws_search_filter_input: Entity<InputState>,
    pub ws_search_case_sensitive: bool,
    pub ws_search_whole_word: bool,
    pub ws_search_use_regex: bool,
    pub ws_search_loading: bool,
    pub ws_search_summary: Option<WorkspaceSearchSummary>,
    pub ws_replace_confirm_pending: bool,

    // Diff 审查与 IDEA 风格 Git 状态
    pub diff_groups: Vec<RepoDiffGroup>,
    pub repo_git_statuses: Vec<RepoGitStatus>,
    pub ws_git_cache: HashMap<WorkspaceId, (Vec<RepoGitStatus>, Vec<RepoDiffGroup>)>,
    pub diff_refresh_seq: u64,
    pub diff_scan_inflight: bool,
    pub diff_unchecked_files: HashSet<(String, String)>,
    pub selected_diff_file: Option<(String, PathBuf, String)>,
    pub current_diff: Option<FileDiff>,
    pub viewing_commit_diff: Option<String>,
    pub diff_sel_start: Option<usize>,
    pub diff_sel_end: Option<usize>,
    pub diff_comment_input: Entity<InputState>,
    pub diff_commit_inputs: HashMap<String, Entity<InputState>>,

    // 一键拉取 / 合并 / 双向冲突解决 / Git Log / 分支管理
    pub git_busy_label: Option<String>,
    pub git_last_report: Option<(bool, String, String)>,
    pub show_git_ops_modal: bool,
    pub git_stash_msg_input: Entity<InputState>,
    pub git_ops_repo_name: Option<String>,
    pub git_ops_branch_catalog: Option<RepoBranchCatalog>,
    pub git_ops_loading_branches: bool,
    pub git_ops_direction: MergeDirection,
    pub git_ops_selected_remote: Option<String>,
    pub git_ops_selected_branch: Option<String>,
    pub git_ops_branch_filter: Entity<InputState>,
    pub git_ops_dirty_prompt: bool,
    pub git_ops_dirty_warning: Option<String>,
    pub git_ops_error: Option<String>,
    pub git_ops_pending_delete: Option<PendingDeleteBranch>,
    pub git_ops_deleting_branch: bool,
    pub git_ops_batch_mode: GitOpsBatchMode,
    pub git_ops_unified_remote_branch: Option<String>,
    pub git_ops_catalogs: HashMap<String, RepoBranchCatalog>,
    pub git_ops_dirty_repos: HashMap<String, bool>,
    pub git_ops_loading_repos: HashSet<String>,
    pub git_ops_repo_plans: HashMap<String, RepoMergePlan>,
    pub batch_merge_queue: Option<BatchMergeQueueState>,
    pub batch_merge_summary: Option<Vec<(String, BatchMergeOutcomeStatus)>>,
    pub merge_resolver: Option<MergeResolverState>,
    pub merge_resolver_minimized: bool,
    pub merge_result_editor: Entity<EditorState>,
    pub merge_editor_ranges: RangeDecorationCollection,
    pub merge_left_scroll: ScrollHandle,
    pub merge_right_scroll: ScrollHandle,
    pub merge_poll_inflight: bool,
    pub show_git_log_panel: bool,
    pub git_log_repo_filter: Option<String>,
    pub git_log_search_input: Entity<InputState>,
    pub git_commits: Vec<GitCommitEntry>,
    pub selected_git_commit: Option<GitCommitEntry>,
    pub selected_commit_files: Vec<ChangedFile>,

    // 插件 UI 状态
    pub plugin_form_state: HashMap<String, String>,
    pub plugin_inputs: HashMap<String, Entity<InputState>>,
    pub plugin_notice: Option<String>,

    // 会话管理弹窗、侧栏三级会话、关于弹窗与安装包升级
    pub dismissed_restore_workspaces: HashSet<WorkspaceId>,
    pub rail_sessions_expanded: HashMap<WorkspaceId, bool>,
    pub rail_open_menu_key: Option<String>,
    pub rail_hovered_row_key: Option<String>,
    pub rail_sessions_show_all: HashSet<WorkspaceId>,
    pub rail_sessions_scanning: bool,
    pub rail_sessions_scan_gen: u64,
    pub rail_sessions_pending_refresh: bool,
    pub rail_sessions_manual_notice: bool,
    pub rail_sessions_cache_hash: u64,
    pub rail_sessions_cache: HashMap<WorkspaceId, Vec<RailSessionEntry>>,
    pub rail_multiselect_ws: Option<WorkspaceId>,
    pub rail_selected_keys: HashSet<String>,
    pub rail_select_anchor: Option<(WorkspaceId, usize)>,
    pub pending_rail_delete_sessions: Vec<RailSessionEntry>,
    pub show_sessions_modal: bool,
    pub sessions_loading: bool,
    pub discovered_sessions: Vec<NativeCliSession>,
    pub sessions_only_current_ws: bool,
    pub pending_delete_session: Option<(String, String, String)>,
    pub session_filter_input: Entity<InputState>,
    pub session_manual_id_input: Entity<InputState>,
    pub session_manual_provider_id: String,
    pub show_about_modal: bool,
    pub show_updater_modal: bool,
    pub updater_config: UpdaterConfig,
    pub updater_session_dismissed_tag: Option<String>,
    pub updater_last_check_at: Option<Instant>,
    pub updater_last_notified_tag: Option<String>,
    pub updater_busy: Option<String>,
    pub updater_download_progress: Option<UpdateDownloadProgress>,
    pub updater_result: Option<Result<ReleaseCheckResult, String>>,
    pub updater_installed_app: Option<PathBuf>,
    pub updater_installed_replaced: bool,
    pub updater_ready_tag: Option<String>,
    pub updater_auto_downloaded_tag: Option<String>,
    pub updater_channel_switch_error: Option<String>,

    // 悬浮 Toast 与关闭确认
    pub status_banner: Option<(bool, String)>,
    pub notice_seq: u64,
    pub pending_force_close: bool,
    pub show_unsaved_exit_modal: bool,
    pub force_quit_confirmed: bool,
    pub _subscriptions: Vec<Subscription>,
}

impl ArbiterApp {
    pub fn new(
        initial_project: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let home = arbiter_home();
        let ctl_bin_dir = sync_arbiter_ctl_binary(&home).unwrap_or_else(|_| home.join("bin"));

        let mut raw_store = ProjectStore::load_from_home(&home)
            .unwrap_or_else(|_| ProjectStore::load_default().expect("初始化 ProjectStore 失败"));

        if let Some(dir) = initial_project {
            let _ = raw_store.register_or_refresh_project(&dir);
        }

        let active_project_id = raw_store.registry.projects.first().map(|p| p.id);
        let active_workspace_id = active_project_id.and_then(|pid| {
            raw_store
                .registry
                .workspaces
                .iter()
                .find(|w| w.project_id == pid && w.is_worktree())
                .or_else(|| {
                    raw_store
                        .registry
                        .workspaces
                        .iter()
                        .find(|w| w.project_id == pid)
                })
                .map(|w| w.id)
        });

        let store = Arc::new(Mutex::new(raw_store));
        let hub = SwarmHub::new(home.clone(), ctl_bin_dir);
        hub.attach_project_store(store.clone());

        let ipc = IpcServer::start(&home, hub.clone()).expect("启动 Arbiter 本地 IPC 服务失败");
        let plugin_host =
            Arc::new(PluginHost::load_from_home(&home).expect("初始化 Arbiter 插件宿主失败"));
        let selected_provider_id = plugin_host
            .available_providers()
            .first()
            .map(|p| p.id.clone())
            .unwrap_or_default();

        let multi_lsp_config = load_multi_lsp_config(&home);
        let lsp = Arc::new(LspManager::new(home.clone(), multi_lsp_config.clone()));
        let lsp_for_hook = lsp.clone();
        let bg_for_hook = cx.background_executor().clone();
        hub.set_before_repo_remove_hook(Arc::new(move |path| {
            let lsp = lsp_for_hook.clone();
            let path = path.to_path_buf();
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            bg_for_hook
                .spawn(async move {
                    let _ = lsp.stop_repo_async(&path).await;
                    let _ = tx.send(());
                })
                .detach();
            let _ = rx.recv();
        }));
        let lsp_java_custom_cmd_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx)
                .placeholder("自定义 Java LSP 可执行命令（仅 Custom 后端生效）");
            if let Some(cmd) = &multi_lsp_config.java.custom_command {
                s.set_value(cmd, window, cx);
            }
            s
        });
        let lsp_lombok_jar_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx)
                .placeholder("Lombok JAR 路径（留空自动探测 Maven/Gradle 缓存）");
            if let Some(jar) = &multi_lsp_config.java.lombok_jar_path {
                s.set_value(&jar.display().to_string(), window, cx);
            }
            s
        });
        let lsp_java_runtime_path_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("输入 JDK 目录路径，如 /Library/Java/.../Contents/Home")
        });
        let mut lsp_custom_cmd_inputs = HashMap::new();
        let mut lsp_custom_args_inputs = HashMap::new();
        let mut lsp_root_markers_inputs = HashMap::new();
        for &lang in LspLangId::all() {
            let init_markers = multi_lsp_config.root_markers_for(lang).join(", ");
            let markers_ent = cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder("pom.xml, .git ...");
                if !init_markers.is_empty() {
                    s.set_value(&init_markers, window, cx);
                }
                s
            });
            lsp_root_markers_inputs.insert(lang, markers_ent);
            if lang == LspLangId::Java {
                continue;
            }
            let init_cmd = multi_lsp_config
                .lang_config(lang)
                .and_then(|c| c.command.clone())
                .unwrap_or_default();
            let init_args = multi_lsp_config
                .lang_config(lang)
                .map(|c| c.args.join(" "))
                .unwrap_or_default();
            let cmd_ent = cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder("自定义命令（留空自动探测）");
                if !init_cmd.is_empty() {
                    s.set_value(&init_cmd, window, cx);
                }
                s
            });
            let args_ent = cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder("附加参数（空格分隔）");
                if !init_args.is_empty() {
                    s.set_value(&init_args, window, cx);
                }
                s
            });
            lsp_custom_cmd_inputs.insert(lang, cmd_ent);
            lsp_custom_args_inputs.insert(lang, args_ent);
        }
        let symbol_search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("输入类名或符号名（支持驼峰如 US -> UserService）...")
        });

        let add_project_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入本地项目目录路径"));
        let new_ws_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入工作区名称"));
        let new_ws_prompt_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("可选，新建终端时自动注入；支持 {{project_name}} / {{workspace_name}} / {{agent_name}} / {{cwd}}")
        });
        let new_ws_branch_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("自定义分支名（可选）"));
        let new_ws_repo_filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("筛选仓库..."));
        let new_ws_branch_filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索分支..."));
        let new_ws_change_id_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("需求单号（如 102488，分支模板使用 {change_id} 时必填）"));
        let new_ws_change_desc_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("需求描述（可选，支持多行，将自动写入 proposal.md）")
        });
        let board_change_filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索变更名称（支持空格多词）..."));
        let rail_pending_filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索需求库..."));
        let spec_settings_hub_path_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("留空表示各仓独立管理；可下拉选择或填写本地路径"));
        let spec_settings_hub_branch_tpl_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("默认 {slug}（如 spec/{slug}）"));
        let spec_settings_code_branch_tpl_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("默认 {slug}（如 feat/{change_id}-{slug}）"));
        let spec_settings_commit_tpl_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("留空使用默认格式，如 feat({repo}): #{change_id} {title}"));
        let openspec_cli_config = load_openspec_cli_config(&home);
        let java_lsp_config = load_java_lsp_config(&home);
        let openspec_install_cmd_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx)
                .placeholder("默认 npm install -g @fission-ai/openspec@latest");
            if let Some(v) = &openspec_cli_config.install_cmd {
                s.set_value(v, window, cx);
            }
            s
        });
        let openspec_upgrade_cmd_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx)
                .placeholder("默认随安装源升级 @fission-ai/openspec@latest");
            if let Some(v) = &openspec_cli_config.upgrade_cmd {
                s.set_value(v, window, cx);
            }
            s
        });
        let openspec_uninstall_cmd_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx)
                .placeholder("默认随安装源卸载 @fission-ai/openspec");
            if let Some(v) = &openspec_cli_config.uninstall_cmd {
                s.set_value(v, window, cx);
            }
            s
        });
        let openspec_registry_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx)
                .placeholder("可选 npm registry 镜像，如 https://registry.npmmirror.com");
            if let Some(v) = &openspec_cli_config.npm_registry {
                s.set_value(v, window, cx);
            }
            s
        });
        let amend_modal_input = cx.new(|cx| {
            let mut s = EditorState::new(window, cx)
                .language("markdown")
                .line_number(false)
                .searchable(false)
                .folding(false)
                .soft_wrap(true)
                .placeholder("描述需求变更内容（如：新增重试次数上限配置并调整接口入参）...\n支持直接粘贴截图 / 拖入文件插路径，⌘+Enter 快捷提交");
            s.set_readonly(false, cx);
            s
        });
        let board_discovery_input = cx.new(|cx| {
            let mut s = EditorState::new(window, cx)
                .language("markdown")
                .line_number(false)
                .searchable(false)
                .folding(false)
                .soft_wrap(true)
                .placeholder("描述你想做什么需求、痛点或背景...\n支持直接粘贴截图 / 拖入文件插路径，⌘+Enter 快捷提交");
            s.set_readonly(false, cx);
            s
        });
        let check_new_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("检查项名称（如 后端单测 / 等待公共包构建）"));
        let check_new_cmd_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("执行命令（命令检查必填，如 cargo test / mvn test）"));
        let rename_input = cx.new(|cx| InputState::new(window, cx).placeholder("输入展示名称"));
        let ws_prompt_edit_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("留空仅默认注入项目与工作区上下文；支持 {{project_name}} / {{workspace_name}} / {{agent_name}} / {{cwd}}")
        });

        let cli_id_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("唯一 ID，如 custom-cli"));
        let cli_name_input = cx.new(|cx| InputState::new(window, cx).placeholder("显示名称"));
        let cli_bin_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("可执行命令或路径"));
        let cli_args_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("启动参数（可选，空格分隔）"));
        let cli_req_env_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("必需环境变量（可选，逗号分隔）"));
        let cli_env_pairs_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("自定义环境变量（可选，KEY=VAL 分号分隔）")
        });
        let cli_install_cmd_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("原生安装命令（可选，如 curl ... | bash 或 brew install ...）")
        });
        let cli_upgrade_cmd_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("原生升级命令（可选，如 claude update）")
        });
        let cli_uninstall_cmd_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("原生卸载命令（可选，如 brew uninstall --cask codex）")
        });
        let board_reject_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("填写打回修改意见..."));
        let board_new_task_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入新任务内容与验证要求..."));
        let board_new_task_group_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("分组名称（如 1. 后端接口）"));
        let board_edit_task_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("编辑任务内容..."));
        let board_quick_slug_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("英文标识（留空自动生成）"));

        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索文件或符号..."));
        let code_comment_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入批注，回车发送..."));
        let ws_search_query_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索内容（回车搜索）..."));
        let ws_search_replace_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("替换为..."));
        let ws_search_filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("文件过滤（如 .rs, src/）"));
        let file_find_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("在当前文件中查找..."));
        let file_replace_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("替换为（正则模式支持 $1 捕获组）...")
        });
        let diff_comment_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入批注，回车发送..."));
        let git_ops_branch_filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("筛选分支（支持模糊搜索）..."));
        let git_stash_msg_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("暂存备注（可选）"));
        let git_log_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("过滤提交信息 / 作者 / Hash..."));
        let session_filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索会话标题 / ID / 目录..."));
        let session_manual_id_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入原生会话 ID 直接导入（如 UUID）...")
        });
        let session_manual_provider_id = selected_provider_id.clone();
        let cached_cli_statuses = load_cached_cli_version_statuses(&home);
        let initial_cli_versions: HashMap<String, String> = cached_cli_statuses
            .iter()
            .map(|(k, v)| (k.clone(), v.current_clean.clone()))
            .collect();
        let mut rail_sessions_expanded = HashMap::new();
        if let Some(ws_id) = active_workspace_id {
            rail_sessions_expanded.insert(ws_id, true);
        }
        let mut updater_config = load_updater_config();
        if current_actual_channel() == ReleaseChannel::Beta
            && updater_config.channel == ReleaseChannel::Stable
        {
            updater_config.channel = ReleaseChannel::Beta;
            let _ = save_updater_config(&updater_config);
        }
        let editor_auto_save = load_editor_auto_save(&home);

        let code_editor = cx.new(|cx| {
            let mut s = EditorState::new(window, cx)
                .language("rust")
                .line_number(true)
                .searchable(false)
                .cursor_surrounding_lines(Some(6))
                .scroll_beyond_last_line(Some(8))
                .gutter_decorations_width(px(4.));
            s.set_readonly(false, cx);
            s
        });
        let (
            editor_jump_ranges,
            editor_search_ranges,
            editor_jump_gutters,
            editor_hierarchy_gutters,
        ) = code_editor.update(cx, |ed, cx| {
            (
                ed.create_range_decorations_collection(Vec::new(), cx),
                ed.create_range_decorations_collection(Vec::new(), cx),
                ed.create_gutter_decorations_collection(Vec::new(), cx),
                ed.create_gutter_decorations_collection(Vec::new(), cx),
            )
        });
        let file_outline_filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("按符号名或类型过滤文件大纲..."));
        let merge_result_editor = cx.new(|cx| {
            let mut s = EditorState::new(window, cx)
                .language("text")
                .line_number(true)
                .searchable(false)
                .cursor_surrounding_lines(Some(6))
                .scroll_beyond_last_line(Some(8));
            s.set_readonly(false, cx);
            s
        });
        let merge_editor_ranges = merge_result_editor.update(cx, |ed, cx| {
            ed.create_range_decorations_collection(Vec::new(), cx)
        });

        let mut box_sizes: HashMap<&'static str, (f32, f32)> = HashMap::new();
        box_sizes.insert("global-search", (660.0, 500.0));
        box_sizes.insert("add-project", (480.0, 200.0));
        box_sizes.insert("new-workspace", (680.0, 640.0));
        box_sizes.insert("cli-settings", (760.0, 560.0));
        box_sizes.insert("lsp-settings", (820.0, 620.0));
        box_sizes.insert("cli-edit", (560.0, 520.0));
        box_sizes.insert("usage", (740.0, 540.0));
        box_sizes.insert("git-ops", (760.0, 540.0));
        box_sizes.insert("merge-resolver", (1080.0, 740.0));
        box_sizes.insert("new-req", (940.0, 590.0));
        box_sizes.insert("updater", (560.0, 420.0));
        box_sizes.insert("about", (420.0, 210.0));
        box_sizes.insert("collab-setup", (480.0, 340.0));
        box_sizes.insert("rename", (440.0, 200.0));
        box_sizes.insert("edit-workspace", (540.0, 380.0));
        box_sizes.insert("sessions", (720.0, 520.0));

        let subscriptions = vec![
            cx.subscribe_in(
                &add_project_input,
                window,
                |this, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.add_root_project_from_input(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &new_ws_name_input,
                window,
                |this, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.create_workspace_from_modal(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &rename_input,
                window,
                |this, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.confirm_rename_modal(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &search_input,
                window,
                |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => this.run_global_search(cx),
                    InputEvent::PressEnter { .. } => {
                        this.confirm_global_search_selection(window, cx);
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &session_filter_input,
                window,
                |_this, _, ev: &InputEvent, _window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &session_manual_id_input,
                window,
                |this, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.import_manual_session(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &board_new_task_input,
                window,
                |this, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.board_add_task_from_ui(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &board_edit_task_input,
                window,
                |this, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.board_save_edit_task(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &code_comment_input,
                window,
                |this, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.send_code_review_comment(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &diff_comment_input,
                window,
                |this, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.send_diff_review_comment(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &new_ws_repo_filter_input,
                window,
                |_this, _, ev: &InputEvent, _window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &board_change_filter_input,
                window,
                |_this, _, ev: &InputEvent, _window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &new_ws_branch_filter_input,
                window,
                |_this, _, ev: &InputEvent, _window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &rail_pending_filter_input,
                window,
                |_this, _, ev: &InputEvent, _window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &new_ws_name_input,
                window,
                |_this, _, ev: &InputEvent, _window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &new_ws_change_id_input,
                window,
                |_this, _, ev: &InputEvent, _window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &spec_settings_hub_path_input,
                window,
                |_this, _, ev: &InputEvent, _window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &spec_settings_hub_branch_tpl_input,
                window,
                |_this, _, ev: &InputEvent, _window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &spec_settings_code_branch_tpl_input,
                window,
                |_this, _, ev: &InputEvent, _window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &spec_settings_commit_tpl_input,
                window,
                |_this, _, ev: &InputEvent, _window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &git_log_search_input,
                window,
                |this, _, ev: &InputEvent, _window, cx| {
                    if matches!(ev, InputEvent::Change | InputEvent::PressEnter { .. }) {
                        this.refresh_git_commits_only(cx);
                    }
                },
            ),
            cx.subscribe_in(
                &board_discovery_input,
                window,
                |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => {
                        this.discovery_draft_has_text = !this
                            .board_discovery_input
                            .read(cx)
                            .value()
                            .trim()
                            .is_empty();
                        cx.notify();
                    }
                    InputEvent::PressEnter {
                        secondary: true, ..
                    } => {
                        if this.show_new_req_modal {
                            match this.new_req_mode {
                                NewRequirementMode::DirectChange => {
                                    this.quick_create_change_from_ui(window, cx);
                                }
                                NewRequirementMode::Incubate => {
                                    this.board_start_discovery(window, cx);
                                }
                            }
                        }
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &amend_modal_input,
                window,
                |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => {
                        this.amend_draft_has_text = !this
                            .amend_modal_input
                            .read(cx)
                            .value()
                            .trim()
                            .is_empty();
                        cx.notify();
                    }
                    InputEvent::PressEnter {
                        secondary: true, ..
                    } => {
                        if this.show_amend_modal {
                            if this.amend_modal_two_phase {
                                this.submit_amend_explore(window, cx);
                            } else {
                                this.submit_amend_proposal_only(window, cx);
                            }
                        }
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &ws_search_query_input,
                window,
                |this, _, ev: &InputEvent, _window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.run_workspace_text_search(cx);
                    }
                },
            ),
            cx.subscribe_in(
                &ws_search_filter_input,
                window,
                |this, _, ev: &InputEvent, _window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.run_workspace_text_search(cx);
                    }
                },
            ),
            cx.subscribe_in(
                &file_find_input,
                window,
                |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => this.recompute_file_find_matches(true, window, cx),
                    InputEvent::PressEnter { secondary, .. } => {
                        this.step_file_find_match(if *secondary { -1 } else { 1 }, window, cx);
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &file_replace_input,
                window,
                |this, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.replace_current_in_file_match(window, cx);
                    }
                },
            ),
            cx.subscribe(&code_editor, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.sync_current_tab_state(cx);
                    if this.file_find_open {
                        this.refresh_file_find_decorations_only(cx);
                    }
                    if this.editor_auto_save && !this.current_file_readonly {
                        this.schedule_debounced_auto_save(cx);
                    }
                    if this.current_virtual_uri.is_none()
                        && !this.current_file_readonly
                        && this.current_file_kind == OpenFileKind::Text
                        && let Some(path) = this.current_file.clone()
                    {
                        let ver = {
                            let entry = this.lsp_doc_versions.entry(path.clone()).or_insert(1);
                            *entry += 1;
                            *entry
                        };
                        let seq = {
                            let entry = this.lsp_did_change_seq.entry(path.clone()).or_insert(0);
                            *entry += 1;
                            *entry
                        };
                        cx.spawn(async move |this, cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(250))
                                .await;
                            let _ = this.update(cx, |app, cx| {
                                if app.lsp_did_change_seq.get(&path).copied() != Some(seq) {
                                    return;
                                }
                                if !app
                                    .open_files
                                    .iter()
                                    .any(|t| t.virtual_uri.is_none() && t.path == path)
                                {
                                    return;
                                }
                                let text_opt = if app.current_virtual_uri.is_none()
                                    && app.current_file.as_ref() == Some(&path)
                                    && app.current_file_kind == OpenFileKind::Text
                                {
                                    let rope = app.code_editor.read(cx).text();
                                    (rope.len() <= 2 * 1024 * 1024).then(|| rope.to_string())
                                } else {
                                    app.open_files
                                        .iter()
                                        .find(|t| {
                                            t.virtual_uri.is_none()
                                                && t.path == path
                                                && t.kind == OpenFileKind::Text
                                        })
                                        .and_then(|t| {
                                            t.draft_content
                                                .as_ref()
                                                .or(Some(&t.disk_content))
                                                .filter(|s| s.len() <= 2 * 1024 * 1024)
                                                .cloned()
                                        })
                                };
                                if let Some(text) = text_opt {
                                    let latest_ver = app
                                        .lsp_doc_versions
                                        .get(&path)
                                        .copied()
                                        .unwrap_or(ver);
                                    let roots = app.all_workspace_roots_for_lsp();
                                    if let Some(client) =
                                        app.lsp.active_client_for_file(&path, &roots)
                                        && client.did_change(&path, latest_ver, &text).is_ok()
                                    {
                                        app.lsp_synced_doc_versions
                                            .insert(path.clone(), latest_ver);
                                        if app.current_virtual_uri.is_none()
                                            && app.current_file.as_ref() == Some(&path)
                                        {
                                            app.schedule_breadcrumbs_refresh(cx);
                                        }
                                    }
                                }
                            });
                        })
                        .detach();
                    }
                    cx.notify();
                }
            }),
            cx.subscribe_in(
                &file_outline_filter_input,
                window,
                |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => {
                        this.file_outline_selected = 0;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        this.confirm_file_outline_selection(window, cx);
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &symbol_search_input,
                window,
                |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => {
                        this.on_symbol_search_input_changed(cx);
                    }
                    InputEvent::PressEnter { .. } => {
                        this.confirm_symbol_search_selection(window, cx);
                    }
                    _ => {}
                },
            ),
            cx.observe(&code_editor, |this, editor, cx| {
                if this.current_file_kind != OpenFileKind::Text {
                    return;
                }
                let cur_line1 = editor.read(cx).cursor_position().line + 1;
                if this.breadcrumbs.file_path.as_ref() != this.current_file.as_ref()
                    || this.breadcrumbs.cursor_line != cur_line1
                {
                    this.schedule_breadcrumbs_refresh(cx);
                }
            }),
        ];

        let mut app = Self {
            store,
            hub: hub.clone(),
            _ipc: ipc,
            plugin_host,
            lsp,
            multi_lsp_config,
            lsp_doc_versions: HashMap::new(),
            lsp_synced_doc_versions: HashMap::new(),
            lsp_did_change_seq: HashMap::new(),
            light_index_last_used_at: None,
            light_index_gen: 0,
            base_indexes: HashMap::new(),
            overlay_indexes: HashMap::new(),
            indexing_projects: HashSet::new(),
            empty_index: ProjectBaseIndex::default(),
            active_project_id,
            active_workspace_id,
            active_tab: MainTab::Swarm,
            sidebar_collapsed: false,
            code_tree_collapsed: false,
            code_terminal_open: true,
            code_terminal_mode: CodeTerminalMode::DockedBottom,
            code_term_tabs_scroll: ScrollHandle::new(),
            code_term_last_scrolled: None,
            floating_term_size: (560.0, 320.0),
            floating_term_offset: (16.0, 38.0),
            active_floating_term_resize: None,
            active_floating_term_drag: None,
            suppress_next_pill_click: false,
            diff_list_collapsed: false,
            collapsed_groups: HashSet::new(),
            expanded_ro_ref: HashSet::new(),
            box_sizes,
            active_box_resize: None,
            show_add_project: false,
            add_project_input,
            show_new_workspace: false,
            new_ws_name_input,
            new_ws_prompt_input,
            new_ws_is_worktree: true,
            new_ws_branch_input,
            new_ws_repo_filter_input,
            new_ws_branch_filter_input,
            new_ws_selected_repos: HashSet::new(),
            new_ws_primary_repo: None,
            new_ws_ref_repos: HashSet::new(),
            new_ws_repo_base_overrides: HashMap::new(),
            new_ws_repo_branches_cache: HashMap::new(),
            new_ws_repo_branches_loading: HashSet::new(),
            new_ws_bind_openspec: true,
            new_ws_change_id_input,
            new_ws_change_desc_input,
            board_change_filter_input,
            rail_pending_filter_input,
            new_ws_from_pending_slug: None,
            new_ws_include_spec_hub: true,
            rename_target: None,
            rename_input,
            ws_prompt_edit_input,
            show_project_spec_settings: false,
            spec_settings_project_id: None,
            spec_settings_hub_path_input,
            spec_settings_hub_repo_name: None,
            spec_settings_hub_mode: SpecHubMode::BranchPr,
            spec_settings_hub_branch_tpl_input,
            spec_settings_code_branch_tpl_input,
            spec_settings_commit_tpl_input,
            openspec_cli_status: None,
            openspec_cli_config,
            openspec_cli_checking: false,
            openspec_cli_show_custom: false,
            openspec_install_cmd_input,
            openspec_upgrade_cmd_input,
            openspec_uninstall_cmd_input,
            openspec_registry_input,
            show_lsp_settings: false,
            java_lsp_config,
            java_lsp_status: None,
            java_lsp_checking: false,
            lsp_probe_statuses: Vec::new(),
            lsp_toolbar_menu_open: false,
            lsp_diag_expanded: false,
            lsp_task_busy: None,
            lsp_task_log: None,
            lsp_last_failed_cmd: None,
            pending_uninstall_lsp: None,
            lsp_custom_cmd_inputs,
            lsp_custom_args_inputs,
            lsp_root_markers_inputs,
            lsp_java_custom_cmd_input,
            lsp_lombok_jar_input,
            lsp_java_runtime_path_input,
            rail_pending_changes: HashMap::new(),
            pending_specs_modal_project_id: None,
            rail_worktree_spec_units: HashMap::new(),
            rail_spec_scanning: false,
            show_cli_settings: false,
            show_cli_edit_modal: false,
            cli_editing_id: None,
            cli_id_input,
            cli_name_input,
            cli_bin_input,
            cli_args_input,
            cli_req_env_input,
            cli_env_pairs_input,
            cli_install_cmd_input,
            cli_upgrade_cmd_input,
            cli_uninstall_cmd_input,
            cli_bin_pending: None,
            cli_filter_tab: CliFilterTab::All,
            cli_versions: initial_cli_versions,
            cli_version_statuses: cached_cli_statuses,
            cli_checking_updates: false,
            cli_task_busy: None,
            cli_task_log: None,
            cli_last_failed_cmd: None,
            pending_uninstall_cli: None,
            show_usage_modal: false,
            usage_tab: UsageModalTab::AgentQuotas,
            usage_range: UsageRange::Days7,
            usage_only_current_ws: false,
            usage_loading: false,
            usage_refreshing_agents: HashSet::new(),
            usage_snapshot: None,
            agent_quota_cards: Vec::new(),
            show_global_search: false,
            global_search_tab: GlobalSearchTab::FilesAndSymbols,
            search_input,
            search_files: Vec::new(),
            search_defs: Vec::new(),
            search_selected_idx: 0,
            active_terminal: None,
            ws_active_terminal_cache: HashMap::new(),
            ws_terminal_layout_cache: HashMap::new(),
            pending_ws_terminal_focus: None,
            terminal_layout: TerminalLayout::Single,
            selected_provider_id,
            collab_pair_names: None,
            terminal_focus_handles: HashMap::new(),
            terminal_views: HashMap::new(),
            show_timeline: false,
            show_swarm_timeline_fold: false,
            last_seen_spec_seq: hub.spec_change_seq(),
            last_seen_repo_seq: hub.repo_change_seq(),
            busy_repo_ops: HashSet::new(),
            pending_paused_resume_workspaces: HashMap::new(),
            paused_planning_resume_in_flight: HashSet::new(),
            pending_repo_remove_confirm: None,
            plan_precheck_prompt: None,
            show_design_repo_adjust_popover: false,
            openspec_snapshot: None,
            openspec_loading: false,
            openspec_selected_root: None,
            openspec_selected_change: None,
            openspec_stores: Vec::new(),
            board_validate_reports: HashMap::new(),
            board_dispatch_state: HashMap::new(),
            board_apply_dispatch_state: HashMap::new(),
            last_tasks_poll_hash: HashMap::new(),
            board_sub_view: BoardSubView::default(),
            tasks_checks_expanded: false,
            stage_history_expanded: false,
            stage_action_menu_open: false,
            show_deliver_modal: false,
            deliver_modal_scope: DeliverScope::default(),
            deliver_modal_checks_expanded: false,
            deliver_selected_repos: HashSet::new(),
            deliver_pending_commit_prefill: HashMap::new(),
            deliver_last_auto_commit_msgs: HashMap::new(),
            show_archive_modal: false,
            archive_modal_confirm_step: ArchiveConfirmStep::default(),
            archive_irreversible_executed: false,
            show_baseline_restore_confirm: false,
            baseline_restore_preview: None,
            board_group_filter: None,
            board_assignee_filter: None,
            board_selected_task_key: None,
            board_reject_input,
            board_new_task_input,
            board_new_task_group_input,
            board_show_new_task: false,
            board_editing_task_key: None,
            board_edit_task_input,
            show_new_req_modal: false,
            new_req_mode: NewRequirementMode::default(),
            new_req_selected_spec_root: None,
            promoting_discovery_id: None,
            board_quick_slug_input,
            board_quick_mode: FlowMode::Quick,
            board_selected_artifact_id: None,
            board_selected_artifact_file: None,
            board_overview_changes: Vec::new(),
            show_amend_modal: false,
            amend_modal_input,
            amend_draft_has_text: false,
            amend_modal_attachments: Vec::new(),
            amend_modal_view_mode: DiscoveryEditorViewMode::default(),
            active_amend_draft_id: None,
            amend_modal_two_phase: true,
            attachment_image_preview: None,
            last_brief_paste_at: None,
            external_proposal_drift: None,
            external_drift_probing: false,
            show_external_drift_diff_modal: false,
            show_full_regenerate_confirm_modal: false,
            board_design_regen_menu_open: false,
            board_tasks_group_dropdown_open: false,
            board_discovery_input,
            discovery_draft_has_text: false,
            board_discovery_attachments: Vec::new(),
            board_discovery_view_mode: DiscoveryEditorViewMode::default(),
            board_discovery_session: BoardSessionChoice::default(),
            board_discovery_history: HashMap::new(),
            board_discovery_selected_id: None,
            active_discovery_draft_id: None,
            confirming_delete_discovery_id: None,
            confirming_clear_discovery_history: false,
            board_dispatch_session: HashMap::new(),
            amend_explore_session_choice: None,
            confirming_manual_complete_task: None,
            mermaid_lightbox: None,
            check_new_name_input,
            check_new_cmd_input,
            check_new_kind: FlowCheckKind::Command,
            check_new_repo: None,
            running_check_ids: HashSet::new(),
            ship_commit_inputs: HashMap::new(),
            last_archive_report: None,
            force_delete_ws_confirm: None,
            busy_git_repos: HashSet::new(),
            busy_archive_ws: HashSet::new(),
            busy_delete_ws: HashSet::new(),
            busy_validate_ws: HashSet::new(),
            busy_merge_ops: false,
            diff_reject_task_key: None,
            code_sub_mode: CodeSubMode::Files,
            doc_view_mode: DocViewMode::Preview,
            review_target: None,
            code_editor: code_editor.clone(),
            editor_jump_ranges,
            editor_search_ranges,
            editor_jump_gutters,
            editor_hierarchy_gutters,
            highlighted_jump_line: None,
            jump_chooser: None,
            file_outline_open: false,
            file_outline_filter_input: file_outline_filter_input.clone(),
            file_outline_items: Vec::new(),
            file_outline_selected: 0,
            current_file_hierarchy_marks: Vec::new(),
            nav_request_seq: 0,
            lsp_attaching: false,
            usages_loading: false,
            file_find_open: false,
            file_replace_open: false,
            file_find_input,
            file_replace_input,
            file_find_case_sensitive: false,
            file_find_whole_word: false,
            file_find_use_regex: false,
            file_find_matches: Vec::new(),
            file_find_active_idx: 0,
            file_find_error: None,
            editor_auto_save,
            auto_save_seq: 0,
            current_file: None,
            current_virtual_uri: None,
            current_file_kind: OpenFileKind::Text,
            current_file_readonly: false,
            current_lang: "rust".to_string(),
            open_files: Vec::new(),
            ws_open_files_cache: HashMap::new(),
            pending_ws_file_restore: None,
            expanded_dirs: HashSet::new(),
            selected_tree_dir: None,
            inline_create: None,
            inline_create_sub: None,
            pending_delete_fs_target: None,
            show_repo_mount_panel: false,
            nav_history: Vec::new(),
            nav_cursor: 0,
            inline_peek: None,
            inline_peek_focus: cx.focus_handle(),
            inline_peek_gen: 0,
            peek_category_filter: PeekCategoryFilter::All,
            peek_include_candidates: false,
            symbol_search: None,
            symbol_search_gen: 0,
            symbol_search_input,
            breadcrumbs: Default::default(),
            doc_symbol_cache: HashMap::new(),
            code_comment_input,
            ws_search_query_input,
            ws_search_replace_input,
            ws_search_filter_input,
            ws_search_case_sensitive: false,
            ws_search_whole_word: false,
            ws_search_use_regex: false,
            ws_search_loading: false,
            ws_search_summary: None,
            ws_replace_confirm_pending: false,
            diff_groups: Vec::new(),
            repo_git_statuses: Vec::new(),
            ws_git_cache: HashMap::new(),
            diff_refresh_seq: 0,
            diff_scan_inflight: false,
            diff_unchecked_files: HashSet::new(),
            selected_diff_file: None,
            current_diff: None,
            viewing_commit_diff: None,
            diff_sel_start: None,
            diff_sel_end: None,
            diff_comment_input,
            diff_commit_inputs: HashMap::new(),
            git_busy_label: None,
            git_last_report: None,
            show_git_ops_modal: false,
            git_stash_msg_input,
            git_ops_repo_name: None,
            git_ops_branch_catalog: None,
            git_ops_loading_branches: false,
            git_ops_direction: MergeDirection::PullIntoCurrent,
            git_ops_selected_remote: None,
            git_ops_selected_branch: None,
            git_ops_branch_filter,
            git_ops_dirty_prompt: false,
            git_ops_dirty_warning: None,
            git_ops_error: None,
            git_ops_pending_delete: None,
            git_ops_deleting_branch: false,
            git_ops_batch_mode: GitOpsBatchMode::default(),
            git_ops_unified_remote_branch: None,
            git_ops_catalogs: HashMap::new(),
            git_ops_dirty_repos: HashMap::new(),
            git_ops_loading_repos: HashSet::new(),
            git_ops_repo_plans: HashMap::new(),
            batch_merge_queue: None,
            batch_merge_summary: None,
            merge_resolver: None,
            merge_resolver_minimized: false,
            merge_result_editor,
            merge_editor_ranges,
            merge_left_scroll: ScrollHandle::new(),
            merge_right_scroll: ScrollHandle::new(),
            merge_poll_inflight: false,
            show_git_log_panel: false,
            git_log_repo_filter: None,
            git_log_search_input,
            git_commits: Vec::new(),
            selected_git_commit: None,
            selected_commit_files: Vec::new(),
            plugin_form_state: HashMap::new(),
            plugin_inputs: HashMap::new(),
            plugin_notice: None,
            dismissed_restore_workspaces: HashSet::new(),
            rail_sessions_expanded,
            rail_open_menu_key: None,
            rail_hovered_row_key: None,
            rail_sessions_show_all: HashSet::new(),
            rail_sessions_scanning: false,
            rail_sessions_scan_gen: 0,
            rail_sessions_pending_refresh: false,
            rail_sessions_manual_notice: false,
            rail_sessions_cache_hash: 0,
            rail_sessions_cache: HashMap::new(),
            rail_multiselect_ws: None,
            rail_selected_keys: HashSet::new(),
            rail_select_anchor: None,
            pending_rail_delete_sessions: Vec::new(),
            show_sessions_modal: false,
            sessions_loading: false,
            discovered_sessions: Vec::new(),
            sessions_only_current_ws: true,
            pending_delete_session: None,
            session_filter_input,
            session_manual_id_input,
            session_manual_provider_id,
            show_about_modal: false,
            show_updater_modal: false,
            updater_config,
            updater_session_dismissed_tag: None,
            updater_last_check_at: None,
            updater_last_notified_tag: None,
            updater_busy: None,
            updater_download_progress: None,
            updater_result: None,
            updater_installed_app: None,
            updater_installed_replaced: false,
            updater_ready_tag: None,
            updater_auto_downloaded_tag: None,
            updater_channel_switch_error: None,
            status_banner: None,
            notice_seq: 0,
            pending_force_close: false,
            show_unsaved_exit_modal: false,
            force_quit_confirmed: false,
            _subscriptions: subscriptions,
        };

        app.install_editor_definition_provider(window, cx);
        app.schedule_background_refresh(cx);
        app.schedule_auto_update_checker(cx);
        app.migrate_native_sessions_to_workspaces_once(cx);
        app.refresh_rail_spec_overview(cx);
        app.refresh_openspec_cli_status(false, cx);
        app.schedule_cli_update_checker(cx);

        cx.background_executor()
            .spawn(async move {
                cleanup_legacy_index_caches(&arbiter_home());
                let _ = cleanup_orphan_merge_worktrees();
            })
            .detach();

        if matches!(app.active_tab, MainTab::Code | MainTab::Diff) {
            app.ensure_active_index_loaded_if_needed(cx);
        }
        if let Some(ws_id) = active_workspace_id {
            app.restore_saved_terminals_for(ws_id, true, cx);
            if let Some(active_name) = app.active_terminal.clone() {
                app.ws_active_terminal_cache.insert(ws_id, active_name);
            }
        }

        let weak_mermaid = cx.weak_entity();
        cx.set_global(crate::mermaid_plugin::MermaidLightboxTrigger(
            std::sync::Arc::new(move |source, _, cx| {
                if let Some(ent) = weak_mermaid.upgrade() {
                    ent.update(cx, |app, cx| app.open_mermaid_lightbox(source, cx));
                }
            }),
        ));

        app
    }

    /// 注册 Editor Cmd+Click 定义查询与跳转回调（定义自身点击联动弹出 Peek 引用/实现）
    fn install_editor_definition_provider(&self, window: &mut Window, cx: &mut Context<Self>) {
        crate::nav_providers::install_editor_providers(self, window, cx);
    }

    /// 后台自适应轮询终端局部重绘及工作区元数据变化（输出与状态彻底解耦，避免刷屏拖垮主窗）
    fn schedule_background_refresh(&self, cx: &mut Context<Self>) {
        let hub = self.hub.clone();
        cx.spawn(async move |this, cx| {
            let mut last_seq: u64 = 0;
            let mut last_activity_at = Instant::now();
            let mut last_term_revs: Vec<(String, u64)> = Vec::new();
            let mut last_ui_meta: Vec<(String, AgentState, String, Option<String>)> = Vec::new();
            let mut last_ws_id: Option<WorkspaceId> = None;
            let mut last_lsp_digest: u64 = 0;
            let mut diff_elapsed = Duration::ZERO;
            let mut merge_poll_elapsed = Duration::ZERO;
            let mut upd_elapsed = Duration::ZERO;
            let mut drift_elapsed = Duration::ZERO;
            let mut tasks_poll_elapsed = Duration::ZERO;
            loop {
                let is_active = last_activity_at.elapsed() < Duration::from_secs(1);
                let step = Duration::from_millis(if is_active { 16 } else { 80 });
                cx.background_executor().timer(step).await;
                diff_elapsed += step;
                merge_poll_elapsed += step;
                upd_elapsed += step;
                drift_elapsed += step;
                tasks_poll_elapsed += step;

                let seq = hub.pty_activity_seq();
                if seq != last_seq {
                    last_seq = seq;
                    last_activity_at = Instant::now();
                }

                let check_diff = diff_elapsed >= Duration::from_secs(4);
                if check_diff {
                    diff_elapsed = Duration::ZERO;
                }
                let check_merge = merge_poll_elapsed >= Duration::from_secs(1);
                if check_merge {
                    merge_poll_elapsed = Duration::ZERO;
                }
                let check_upd = upd_elapsed >= Duration::from_secs(60);
                if check_upd {
                    upd_elapsed = Duration::ZERO;
                }
                let check_drift = drift_elapsed >= Duration::from_secs(25);
                if check_drift {
                    drift_elapsed = Duration::ZERO;
                }
                let check_tasks_poll = tasks_poll_elapsed >= Duration::from_millis(2500);
                if check_tasks_poll {
                    tasks_poll_elapsed = Duration::ZERO;
                }

                let alive = this
                    .update(cx, |app, cx| {
                        let cur_lsp_digest = app.lsp.status_digest();
                        if cur_lsp_digest != last_lsp_digest {
                            last_lsp_digest = cur_lsp_digest;
                            cx.notify();
                        }
                        let Some(ws_id) = app.active_workspace_id else {
                            return;
                        };
                        if last_ws_id != Some(ws_id) {
                            last_ws_id = Some(ws_id);
                            last_term_revs.clear();
                            last_ui_meta.clear();
                        }
                        let terms = hub.workspace_terminals(ws_id);
                        let cur_revs: Vec<(String, u64)> = terms
                            .iter()
                            .map(|t| (t.agent_name.clone(), t.revision()))
                            .collect();
                        if cur_revs != last_term_revs {
                            last_activity_at = Instant::now();
                            for (idx, (name, rev)) in cur_revs.iter().enumerate() {
                                let changed =
                                    last_term_revs.get(idx) != Some(&(name.clone(), *rev));
                                if changed
                                    && let Some(view) =
                                        app.terminal_views.get(&(ws_id, name.clone())).cloned()
                                {
                                    view.update(cx, |_, cx| cx.notify());
                                }
                            }
                            last_term_revs = cur_revs;
                        }

                        let cur_meta: Vec<(String, AgentState, String, Option<String>)> = terms
                            .iter()
                            .map(|t| {
                                (
                                    t.agent_name.clone(),
                                    t.agent_state(),
                                    t.display_title(),
                                    t.session_id(),
                                )
                            })
                            .collect();
                        if cur_meta != last_ui_meta {
                            let mut finished_agents: Vec<String> = Vec::new();
                            for (name, cur_state, _, _) in &cur_meta {
                                if matches!(cur_state, AgentState::Idle | AgentState::Exited)
                                    && last_ui_meta
                                        .iter()
                                        .find(|(n, _, _, _)| n == name)
                                        .is_some_and(|(_, prev_state, _, _)| {
                                            matches!(
                                                prev_state,
                                                AgentState::Busy | AgentState::WaitingApproval
                                            )
                                        })
                                {
                                    finished_agents.push(name.clone());
                                }
                            }
                            if !finished_agents.is_empty() {
                                let matches_finished = |ds: &OpenSpecDispatchState| {
                                    ds.active_phase.is_some()
                                        && ds
                                            .target_agent
                                            .as_deref()
                                            .is_some_and(|target| {
                                                finished_agents.iter().any(|n| n == target)
                                            })
                                };
                                let need_snapshot_refresh = app
                                    .board_dispatch_state
                                    .get(&ws_id)
                                    .is_some_and(matches_finished)
                                    || app
                                        .board_apply_dispatch_state
                                        .get(&ws_id)
                                        .is_some_and(matches_finished);
                                if need_snapshot_refresh {
                                    app.refresh_openspec_snapshot(cx);
                                }
                            }
                            last_ui_meta = cur_meta;
                            cx.notify();
                        }

                        if check_tasks_poll
                            && !app.openspec_loading
                            && hub.workspace_flow_config(ws_id).mode != FlowMode::Scratch
                            && app.has_active_parallel_dev(ws_id)
                            && let Some((spec_root, chg)) =
                                app.resolve_active_spec_root_and_change(ws_id)
                        {
                            let new_hash = app.compute_active_tasks_md_hash(ws_id, &spec_root, &chg);
                            let prev_hash = app.last_tasks_poll_hash.insert(ws_id, new_hash);
                            if prev_hash != Some(new_hash) {
                                app.refresh_openspec_snapshot(cx);
                            }
                        }

                        if check_drift
                            && !app.external_drift_probing
                            && hub.workspace_flow_config(ws_id).mode != FlowMode::Scratch
                            && app.resolve_active_spec_root_and_change(ws_id).is_some()
                        {
                            app.check_external_proposal_drift(false, cx);
                        }

                        if check_merge
                            && app.merge_resolver.as_ref().is_some_and(|r| {
                                matches!(r.layer, MergeResolverLayer::FileList) || r.ai_dispatched
                            })
                        {
                            app.poll_merge_resolver_ai_changes(cx);
                        }
                        if check_diff
                            && matches!(app.active_tab, MainTab::Code | MainTab::Diff)
                            && matches!(app.code_sub_mode, CodeSubMode::Changes)
                            && app.git_busy_label.is_none()
                            && !app.diff_scan_inflight
                        {
                            app.refresh_diffs(cx);
                        }
                        if check_upd {
                            let idle_secs = app.multi_lsp_config.global.idle_timeout_secs;
                            let lsp = app.lsp.clone();
                            cx.background_executor()
                                .spawn(async move {
                                    let _ = lsp.evict_idle_async(idle_secs).await;
                                })
                                .detach();
                            app.maybe_unload_light_indexes(cx);
                        }
                        if check_upd
                            && app.updater_config.auto_check
                            && app.updater_busy.is_none()
                            && app
                                .updater_last_check_at
                                .is_none_or(|t| t.elapsed() >= Duration::from_secs(900))
                        {
                            app.check_github_update_async(true, cx);
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    /// 启动后延时 3 秒静默检查 GitHub 最新版本，之后每 15 分钟巡检一次
    fn schedule_auto_update_checker(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            loop {
                let alive = this
                    .update(cx, |app, cx| {
                        if app.updater_config.auto_check && app.updater_busy.is_none() {
                            app.check_github_update_async(true, cx);
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_secs(900))
                    .await;
            }
        })
        .detach();
    }

    /// 启动后延时 3 秒利用 6h 本地缓存静默检查已启用 Agent 是否有新版本
    fn schedule_cli_update_checker(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let _ = this.update(cx, |app, cx| {
                app.check_cli_updates_async(false, cx);
            });
        })
        .detach();
    }

    pub fn projects(&self) -> Vec<RootProject> {
        self.store
            .lock()
            .map(|s| s.registry.projects.clone())
            .unwrap_or_default()
    }

    pub fn workspaces_for_project(&self, project_id: ProjectId) -> Vec<Workspace> {
        self.store
            .lock()
            .map(|s| {
                s.registry
                    .workspaces
                    .iter()
                    .filter(|w| w.project_id == project_id)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn active_project(&self) -> Option<RootProject> {
        let pid = self.active_project_id?;
        self.store
            .lock()
            .ok()
            .and_then(|s| s.get_project(pid).cloned())
    }

    pub fn active_workspace(&self) -> Option<Workspace> {
        let ws_id = self.active_workspace_id?;
        self.store
            .lock()
            .ok()
            .and_then(|s| s.get_workspace(ws_id).cloned())
    }

    pub fn set_notice(&mut self, is_error: bool, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.notice_seq = self.notice_seq.wrapping_add(1);
        let seq = self.notice_seq;
        self.status_banner = Some((is_error, msg.into()));
        cx.notify();

        let delay_ms = if is_error { 5000 } else { 2400 };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.notice_seq == seq && !app.pending_force_close {
                    app.status_banner = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn clear_notice(&mut self, cx: &mut Context<Self>) {
        self.notice_seq = self.notice_seq.wrapping_add(1);
        self.status_banner = None;
        self.pending_force_close = false;
        cx.notify();
    }

    /// 汇总当前工作区及缓存工作区中所有尚未落盘的文本文件
    pub fn collect_all_unsaved_files(&mut self, cx: &Context<Self>) -> Vec<PathBuf> {
        self.sync_current_tab_state(cx);
        let mut out: Vec<PathBuf> = Vec::new();
        for tab in &self.open_files {
            if tab.kind == OpenFileKind::Text
                && !tab.readonly
                && tab.virtual_uri.is_none()
                && tab.dirty
                && !out.contains(&tab.path)
            {
                out.push(tab.path.clone());
            }
        }
        for (tabs, _) in self.ws_open_files_cache.values() {
            for tab in tabs {
                if tab.kind == OpenFileKind::Text
                    && !tab.readonly
                    && tab.virtual_uri.is_none()
                    && tab.dirty
                    && !out.contains(&tab.path)
                {
                    out.push(tab.path.clone());
                }
            }
        }
        out
    }

    /// 退出前保存跨工作区所有未保存文本文件
    pub fn save_every_unsaved_file_across_workspaces(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<usize, String> {
        self.sync_current_tab_state(cx);
        let cur_text = self
            .current_file
            .as_ref()
            .filter(|_| self.current_file_kind == OpenFileKind::Text)
            .map(|_| self.code_editor.read(cx).text().to_string());
        let mut saved_cnt = 0usize;
        let mut errors = Vec::new();

        for tab in &mut self.open_files {
            if tab.kind != OpenFileKind::Text
                || tab.readonly
                || tab.virtual_uri.is_some()
                || !tab.dirty
            {
                continue;
            }
            let text_opt = if self.current_virtual_uri.is_none()
                && self.current_file.as_ref() == Some(&tab.path)
            {
                cur_text.clone().filter(|t| *t != tab.disk_content)
            } else {
                tab.draft_content.clone()
            };
            let Some(next_text) = text_opt else {
                tab.dirty = false;
                continue;
            };
            match fs::write(&tab.path, &next_text) {
                Ok(()) => {
                    tab.disk_content = next_text;
                    tab.draft_content = None;
                    tab.dirty = false;
                    saved_cnt += 1;
                }
                Err(e) => errors.push(format!("{}: {e}", tab.path.display())),
            }
        }

        for (tabs, _) in self.ws_open_files_cache.values_mut() {
            for tab in tabs.iter_mut() {
                if tab.kind != OpenFileKind::Text
                    || tab.readonly
                    || tab.virtual_uri.is_some()
                    || !tab.dirty
                {
                    continue;
                }
                let Some(next_text) = tab.draft_content.clone() else {
                    tab.dirty = false;
                    continue;
                };
                match fs::write(&tab.path, &next_text) {
                    Ok(()) => {
                        tab.disk_content = next_text;
                        tab.draft_content = None;
                        tab.dirty = false;
                        saved_cnt += 1;
                    }
                    Err(e) => errors.push(format!("{}: {e}", tab.path.display())),
                }
            }
        }

        if saved_cnt > 0 {
            self.refresh_diffs(cx);
            if let Some(ws_id) = self.active_workspace_id {
                self.rebuild_overlay_for_workspace(ws_id, cx);
            }
        }
        if errors.is_empty() {
            Ok(saved_cnt)
        } else {
            Err(errors.join("; "))
        }
    }

    /// 窗口关闭确认：存在未保存文件时弹出保存确认框；存在 Busy/WaitingApproval 终端时拦截一次提示确认；退出前清理合并租约
    pub fn handle_window_should_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.force_quit_confirmed {
            if let Some(lease) = self.merge_resolver.as_ref().and_then(|r| r.session.lease.as_ref()) {
                let _ = cleanup_merge_lease(lease);
            }
            self.lsp.shutdown_all_detached();
            self.hub.shutdown_all();
            return true;
        }
        if !self.collect_all_unsaved_files(cx).is_empty() {
            self.close_all_modals();
            self.show_unsaved_exit_modal = true;
            cx.notify();
            return false;
        }
        if self.pending_force_close || !self.hub.any_busy() {
            if let Some(lease) = self.merge_resolver.as_ref().and_then(|r| r.session.lease.as_ref()) {
                let _ = cleanup_merge_lease(lease);
            }
            self.lsp.shutdown_all_detached();
            self.hub.shutdown_all();
            return true;
        }
        self.pending_force_close = true;
        self.status_banner = Some((
            true,
            "当前仍有运行中或等待审批的 CLI 终端：再次点击窗口关闭按钮可强制终止并退出".to_string(),
        ));
        cx.notify();
        false
    }

    /// 统一切换并持久化工作区当前激活终端焦点（并更新跨工作区记忆缓存）
    pub fn activate_workspace_terminal(&mut self, ws_id: WorkspaceId, agent_name: Option<String>) {
        if self.active_workspace_id == Some(ws_id) {
            self.active_terminal = agent_name.clone();
        }
        if let Some(ref name) = agent_name {
            self.ws_active_terminal_cache.insert(ws_id, name.clone());
        } else {
            self.ws_active_terminal_cache.remove(&ws_id);
        }
        for t in self.hub.workspace_terminals(ws_id) {
            t.set_focused(agent_name.as_deref() == Some(t.agent_name.as_str()));
        }
        self.hub.persist_workspace_terminals(ws_id);
    }

    pub fn select_workspace(
        &mut self,
        project_id: ProjectId,
        workspace_id: WorkspaceId,
        cx: &mut Context<Self>,
    ) {
        let ws_changed = self.active_workspace_id != Some(workspace_id);
        let (closing_paths_for_lsp, old_roots_for_lsp) = if ws_changed {
            let paths: Vec<PathBuf> = self
                .open_files
                .iter()
                .filter(|t| t.virtual_uri.is_none() && t.kind == OpenFileKind::Text)
                .map(|t| t.path.clone())
                .collect();
            let roots = self.all_workspace_roots_for_lsp();
            (paths, roots)
        } else {
            (Vec::new(), Vec::new())
        };
        if ws_changed && let Some(prev_ws) = self.active_workspace_id {
            if let Some(prev_term) = self.active_terminal.clone() {
                self.ws_active_terminal_cache.insert(prev_ws, prev_term);
            }
            self.ws_terminal_layout_cache.insert(
                prev_ws,
                (self.terminal_layout, self.collab_pair_names.clone()),
            );
            self.sync_current_tab_state(cx);
            if self.editor_auto_save {
                self.save_all_dirty_files_silent(cx);
            }
            let prev_tabs = std::mem::take(&mut self.open_files);
            let prev_active = self.current_file.take();
            self.ws_open_files_cache
                .insert(prev_ws, (prev_tabs, prev_active));
            self.discard_uncommitted_discovery_draft_dir();
            self.discard_uncommitted_amend_draft_dir();
            self.confirming_delete_discovery_id = None;
            self.confirming_clear_discovery_history = false;
            self.confirming_manual_complete_task = None;
            self.amend_explore_session_choice = None;
        }
        self.active_project_id = Some(project_id);
        self.active_workspace_id = Some(workspace_id);
        self.rail_sessions_expanded
            .entry(workspace_id)
            .or_insert(true);
        self.expanded_dirs.clear();
        self.selected_tree_dir = None;
        self.inline_create = None;
        self.inline_create_sub = None;
        self.expanded_ro_ref.clear();
        if self.hub.workspace_terminals(workspace_id).is_empty() {
            self.restore_saved_terminals_for(workspace_id, true, cx);
        }

        let terms = self.hub.workspace_terminals(workspace_id);
        if let Some((cached_layout, cached_pair)) =
            self.ws_terminal_layout_cache.get(&workspace_id).cloned()
        {
            let pair_ok = cached_pair.as_ref().is_some_and(|(a, b)| {
                terms.iter().any(|t| &t.agent_name == a && t.is_alive())
                    && terms.iter().any(|t| &t.agent_name == b && t.is_alive())
            });
            if cached_layout == TerminalLayout::Dual && (terms.len() >= 2 || pair_ok) {
                self.terminal_layout = TerminalLayout::Dual;
                self.collab_pair_names = if pair_ok { cached_pair } else { None };
            } else {
                self.terminal_layout = TerminalLayout::Single;
                self.collab_pair_names = None;
            }
        } else {
            self.terminal_layout = TerminalLayout::Single;
            self.collab_pair_names = None;
        }

        let remembered_term = self
            .ws_active_terminal_cache
            .get(&workspace_id)
            .filter(|name| terms.iter().any(|t| &t.agent_name == *name))
            .cloned()
            .or_else(|| {
                terms
                    .iter()
                    .find(|t| t.is_focused())
                    .map(|t| t.agent_name.clone())
            })
            .or_else(|| terms.first().map(|t| t.agent_name.clone()));
        self.activate_workspace_terminal(workspace_id, remembered_term.clone());
        self.pending_ws_terminal_focus = remembered_term.map(|n| (workspace_id, n));

        if ws_changed {
            self.nav_request_seq = self.nav_request_seq.wrapping_add(1);
            self.lsp_doc_versions.clear();
            self.lsp_synced_doc_versions.clear();
            self.lsp_did_change_seq.clear();
            let lsp = self.lsp.clone();
            cx.background_executor()
                .spawn(async move {
                    for path in closing_paths_for_lsp {
                        if let Some(client) = lsp.active_client_for_file(&path, &old_roots_for_lsp) {
                            let _ = client.did_close(&path);
                        }
                    }
                    lsp.shutdown_all_async().await;
                })
                .detach();
            self.jump_chooser = None;
            self.file_outline_open = false;
            self.file_outline_items.clear();
            self.current_file_hierarchy_marks.clear();
            self.editor_hierarchy_gutters.set(Vec::new(), cx);
            let flow_cfg = self.hub.workspace_flow_config(workspace_id);
            self.openspec_snapshot = None;
            self.openspec_selected_root = flow_cfg.spec_root.clone();
            self.openspec_selected_change = flow_cfg.active_change.clone();
            self.new_req_selected_spec_root = None;
            self.last_archive_report = None;
            self.tasks_checks_expanded = false;
            self.stage_history_expanded = false;
            self.stage_action_menu_open = false;
            self.show_deliver_modal = false;
            self.deliver_modal_scope = DeliverScope::default();
            self.deliver_modal_checks_expanded = false;
            self.deliver_selected_repos.clear();
            self.deliver_pending_commit_prefill.clear();
            self.deliver_last_auto_commit_msgs.clear();
            self.show_archive_modal = false;
            self.archive_modal_confirm_step = ArchiveConfirmStep::default();
            self.archive_irreversible_executed = false;
            self.show_baseline_restore_confirm = false;
            self.baseline_restore_preview = None;
            self.board_selected_task_key = None;
            self.board_editing_task_key = None;
            self.board_group_filter = None;
            self.board_assignee_filter = None;
            self.board_selected_artifact_id = None;
            self.board_selected_artifact_file = None;
            self.show_amend_modal = false;
            self.amend_modal_attachments.clear();
            self.amend_modal_view_mode = DiscoveryEditorViewMode::Edit;
            self.attachment_image_preview = None;
            self.external_proposal_drift = None;
            self.external_drift_probing = false;
            self.show_external_drift_diff_modal = false;
            self.show_full_regenerate_confirm_modal = false;
            self.board_design_regen_menu_open = false;
            self.show_design_repo_adjust_popover = false;
            self.board_tasks_group_dropdown_open = false;
            self.diff_reject_task_key = None;
            self.git_ops_repo_name = None;
            self.git_ops_branch_catalog = None;
            self.git_ops_selected_remote = None;
            self.git_ops_selected_branch = None;
            self.git_ops_dirty_prompt = false;
            self.git_ops_dirty_warning = None;
            self.git_ops_error = None;
            self.git_ops_unified_remote_branch = None;
            self.git_ops_catalogs.clear();
            self.git_ops_dirty_repos.clear();
            self.git_ops_loading_repos.clear();
            self.git_ops_repo_plans.clear();
            self.batch_merge_summary = None;
            self.ws_search_summary = None;
            self.ws_replace_confirm_pending = false;
            self.refresh_openspec_snapshot(cx);
            if let Some((cached_tabs, cached_active)) =
                self.ws_open_files_cache.remove(&workspace_id)
            {
                self.open_files = cached_tabs;
                self.current_file = None;
                self.current_virtual_uri = None;
                self.pending_ws_file_restore = Some(cached_active);
            } else {
                self.open_files.clear();
                self.current_file = None;
                self.current_virtual_uri = None;
                self.pending_ws_file_restore = Some(None);
            }
        }
        self.inline_peek = None;
        self.breadcrumbs = Default::default();
        self.doc_symbol_cache.clear();
        self.highlighted_jump_line = None;
        self.clear_jump_highlights(cx);
        if let Some((cached_st, cached_df)) = self.ws_git_cache.get(&workspace_id).cloned() {
            self.repo_git_statuses = cached_st;
            self.diff_groups = cached_df;
        } else {
            self.diff_groups.clear();
            self.repo_git_statuses.clear();
        }
        self.diff_unchecked_files.clear();
        self.current_diff = None;
        self.viewing_commit_diff = None;
        self.selected_diff_file = None;
        self.git_commits.clear();
        self.selected_git_commit = None;
        self.selected_commit_files.clear();
        self.base_indexes.retain(|&k, _| k == project_id);
        self.overlay_indexes.retain(|&k, _| k == workspace_id);
        if matches!(self.active_tab, MainTab::Code | MainTab::Diff) || self.show_global_search {
            self.ensure_active_index_loaded_if_needed(cx);
        }
        self.refresh_diffs(cx);
        if ws_changed {
            self.rail_sessions_cache_hash = 0;
            self.refresh_rail_native_sessions(cx);
        }
        cx.notify();
    }

    pub fn add_root_project_from_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.add_project_input.read(cx).value().to_string();
        let path = normalize_user_path(&raw);
        if path.as_os_str().is_empty() {
            self.set_notice(true, "请输入根项目本地目录路径", cx);
            return;
        }
        if self.import_root_project_path(path, cx) {
            self.show_add_project = false;
            self.add_project_input
                .update(cx, |i, cx| i.set_value("", window, cx));
        }
    }

    pub fn import_root_project_path(&mut self, raw_path: PathBuf, cx: &mut Context<Self>) -> bool {
        let res = {
            let Ok(mut store) = self.store.lock() else {
                self.set_notice(true, "ProjectStore 锁异常", cx);
                return false;
            };
            store.register_or_refresh_project(&raw_path)
        };
        match res {
            Ok(pid) => {
                let ws_id = self.workspaces_for_project(pid).first().map(|w| w.id);
                let imported_dir = self
                    .store
                    .lock()
                    .ok()
                    .and_then(|s| {
                        s.get_project(pid)
                            .map(|p| p.root_path.display().to_string())
                    })
                    .unwrap_or_else(|| raw_path.display().to_string());
                self.active_project_id = Some(pid);
                self.active_workspace_id = ws_id;
                self.base_indexes.retain(|&k, _| k == pid);
                self.overlay_indexes.retain(|&k, _| Some(k) == ws_id);
                if matches!(self.active_tab, MainTab::Code | MainTab::Diff)
                    || self.show_global_search
                {
                    self.ensure_active_index_loaded_if_needed(cx);
                }
                self.refresh_rail_spec_overview(cx);
                self.set_notice(false, format!("已导入根项目: {imported_dir}"), cx);
                true
            }
            Err(e) => {
                self.set_notice(true, format!("导入根项目失败: {e:#}"), cx);
                false
            }
        }
    }

    /// 打开系统原生目录选择弹窗，选定后直接完成扫描与导入
    pub fn browse_root_project(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择根项目本地目录".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(chosen) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |app, cx| {
                if app.import_root_project_path(chosen, cx) {
                    app.show_add_project = false;
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn ensure_terminal_focus_handle(
        &mut self,
        ws_id: WorkspaceId,
        agent_name: &str,
        cx: &mut Context<Self>,
    ) -> FocusHandle {
        self.terminal_focus_handles
            .entry((ws_id, agent_name.to_string()))
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    pub fn ensure_terminal_view(
        &mut self,
        ws_id: WorkspaceId,
        term: &Arc<ManagedTerminal>,
        cx: &mut Context<Self>,
    ) -> Entity<TerminalView> {
        let fh = self.ensure_terminal_focus_handle(ws_id, &term.agent_name, cx);
        let app_weak = cx.weak_entity();
        let key = (ws_id, term.agent_name.clone());
        if let Some(existing) = self.terminal_views.get(&key).cloned() {
            if !Arc::ptr_eq(&existing.read(cx).term, term) {
                existing.update(cx, |tv, cx| {
                    tv.term = term.clone();
                    tv.focus_handle = fh.clone();
                    tv.app = app_weak.clone();
                    cx.notify();
                });
            }
            return existing;
        }
        let view =
            cx.new(|_| TerminalView::new(ws_id, term.clone(), self.hub.clone(), fh, app_weak));
        self.terminal_views.insert(key, view.clone());
        view
    }

    pub fn refresh_project_by_id(&mut self, pid: ProjectId, cx: &mut Context<Self>) {
        let root_path = self
            .store
            .lock()
            .ok()
            .and_then(|s| s.get_project(pid).map(|p| p.root_path.clone()));
        let Some(path) = root_path else {
            return;
        };
        if self.import_root_project_path(path, cx) {
            self.base_indexes.remove(&pid);
            let _ = fs::remove_file(project_base_cache_path(&arbiter_home(), pid));
            if matches!(self.active_tab, MainTab::Code | MainTab::Diff) || self.show_global_search {
                self.ensure_project_indexed(pid, cx);
            }
        }
    }

    pub fn remove_project_by_id(&mut self, pid: ProjectId, cx: &mut Context<Self>) {
        let res = self
            .store
            .lock()
            .map_err(|e| anyhow::anyhow!("Store 锁异常: {e}"))
            .and_then(|mut s| s.remove_project(pid));
        if let Err(e) = res {
            self.set_notice(true, format!("移除根项目失败: {e:#}"), cx);
            return;
        }
        self.base_indexes.remove(&pid);
        let _ = fs::remove_file(project_base_cache_path(&arbiter_home(), pid));
        self.indexing_projects.remove(&pid);
        if self.active_project_id == Some(pid) {
            self.active_project_id = self.projects().first().map(|p| p.id);
            self.active_workspace_id = self
                .active_project_id
                .and_then(|next_pid| self.workspaces_for_project(next_pid).first().map(|w| w.id));
            self.current_file = None;
            self.diff_groups.clear();
            self.current_diff = None;
        }
        self.set_notice(false, "已从列表移除该项目（本地文件未删除）", cx);
    }

    pub fn reorder_project_in_rail(
        &mut self,
        dragged_id: ProjectId,
        target_id: ProjectId,
        cx: &mut Context<Self>,
    ) {
        let res = self
            .store
            .lock()
            .map_err(|e| anyhow::anyhow!("Store 锁异常: {e}"))
            .and_then(|mut s| s.reorder_project(dragged_id, target_id));
        match res {
            Ok(true) => cx.notify(),
            Ok(false) => {}
            Err(e) => self.set_notice(true, format!("调整项目顺序失败: {e:#}"), cx),
        }
    }

    pub fn reorder_workspace_in_rail(
        &mut self,
        project_id: ProjectId,
        dragged_id: WorkspaceId,
        target_id: Option<WorkspaceId>,
        cx: &mut Context<Self>,
    ) {
        let res = self
            .store
            .lock()
            .map_err(|e| anyhow::anyhow!("Store 锁异常: {e}"))
            .and_then(|mut s| s.reorder_workspace(project_id, dragged_id, target_id));
        match res {
            Ok(true) => cx.notify(),
            Ok(false) => {}
            Err(e) => self.set_notice(true, format!("调整工作区顺序失败: {e:#}"), cx),
        }
    }

    pub fn open_rename_modal(
        &mut self,
        target: RenameTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (current_name, current_prompt) = match &target {
            RenameTarget::Project { current_name, .. }
            | RenameTarget::File { current_name, .. } => (current_name.clone(), None),
            RenameTarget::Terminal { current_title, .. }
            | RenameTarget::NativeSession { current_title, .. } => (current_title.clone(), None),
            RenameTarget::Workspace {
                current_name,
                current_prompt,
                ..
            } => (current_name.clone(), Some(current_prompt.clone())),
        };
        self.close_all_modals();
        self.rename_target = Some(target);
        if let Some(prompt) = current_prompt {
            self.ws_prompt_edit_input
                .update(cx, |i, cx| i.set_value(prompt, window, cx));
        }
        self.rename_input.update(cx, |i, cx| {
            i.set_value(current_name, window, cx);
            i.focus(window, cx);
        });
        cx.notify();
    }

    pub fn reset_terminal_custom_title(
        &mut self,
        ws_id: WorkspaceId,
        agent_name: &str,
        cx: &mut Context<Self>,
    ) {
        self.hub.set_terminal_custom_title(ws_id, agent_name, None);
        self.rename_target = None;
        self.set_notice(false, "已恢复跟随会话自动命名", cx);
    }

    pub fn confirm_rename_modal(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.rename_target.clone() else {
            return;
        };
        let new_name = self.rename_input.read(cx).value().trim().to_string();
        if new_name.is_empty() {
            self.set_notice(true, "名称不能为空", cx);
            return;
        }

        match target {
            RenameTarget::Project { id, .. } => {
                let res = self
                    .store
                    .lock()
                    .map_err(|e| anyhow::anyhow!("Store 锁异常: {e}"))
                    .and_then(|mut s| s.rename_project(id, &new_name));
                match res {
                    Ok(()) => {
                        self.hub.refresh_workspace_prompt_files(id);
                        self.rename_target = None;
                        cx.notify();
                    }
                    Err(e) => self.set_notice(true, format!("保存失败: {e:#}"), cx),
                }
            }
            RenameTarget::Workspace { id, .. } => {
                let ws_prompt = self.ws_prompt_edit_input.read(cx).value().to_string();
                let res = self
                    .store
                    .lock()
                    .map_err(|e| anyhow::anyhow!("Store 锁异常: {e}"))
                    .and_then(|mut s| s.update_workspace_meta(id, &new_name, ws_prompt));
                match res {
                    Ok(()) => {
                        self.hub.refresh_workspace_prompt_files(id);
                        self.rename_target = None;
                        cx.notify();
                    }
                    Err(e) => self.set_notice(true, format!("保存失败: {e:#}"), cx),
                }
            }
            RenameTarget::Terminal {
                ws_id, agent_name, ..
            } => {
                let Some((provider_id, sid_opt, cwd)) =
                    self.hub
                        .set_terminal_custom_title(ws_id, &agent_name, Some(new_name.clone()))
                else {
                    self.rename_target = None;
                    return;
                };
                let effective_sid = sid_opt.or_else(|| {
                    if provider_id != "shell" {
                        self.hub.detect_terminal_session_now(ws_id, &agent_name)
                    } else {
                        None
                    }
                });
                self.rename_target = None;
                if let Some(sid) = effective_sid {
                    match rename_native_session(&provider_id, &sid, Some(&cwd), &new_name) {
                        Ok(native_updated) => {
                            self.hub.sync_terminal_session_by_id(
                                &provider_id,
                                &sid,
                                &new_name,
                                !native_updated,
                            );
                            for s in &mut self.discovered_sessions {
                                if s.provider_id == provider_id && s.session_id == sid {
                                    s.title = new_name.clone();
                                }
                            }
                            self.rail_sessions_cache_hash = 0;
                            let msg = if native_updated {
                                "已同步修改终端与底层会话名称".to_string()
                            } else {
                                format!("终端与 Arbiter 会话已重命名为 {new_name}")
                            };
                            self.set_notice(false, msg, cx);
                        }
                        Err(e) => {
                            self.set_notice(
                                false,
                                format!("已修改终端名称（底层会话暂不支持或同步失败: {e}）"),
                                cx,
                            );
                        }
                    }
                } else {
                    self.set_notice(false, format!("终端已重命名为 {new_name}"), cx);
                }
                cx.notify();
            }
            RenameTarget::NativeSession {
                provider_id,
                session_id,
                cwd,
                reopen_sessions_modal,
                ..
            } => {
                match rename_native_session(&provider_id, &session_id, cwd.as_deref(), &new_name) {
                    Ok(native_updated) => {
                        for s in &mut self.discovered_sessions {
                            if s.provider_id == provider_id && s.session_id == session_id {
                                s.title = new_name.clone();
                            }
                        }
                        self.hub.sync_terminal_session_by_id(
                            &provider_id,
                            &session_id,
                            &new_name,
                            !native_updated,
                        );
                        self.rail_sessions_cache_hash = 0;
                        self.rename_target = None;
                        if reopen_sessions_modal {
                            self.show_sessions_modal = true;
                        }
                        let msg = if native_updated {
                            format!("会话已重命名为「{new_name}」")
                        } else {
                            format!(
                                "已保存本地会话名称「{new_name}」（该 Agent 暂不支持改写原生记录）"
                            )
                        };
                        self.set_notice(false, msg, cx);
                        cx.notify();
                    }
                    Err(e) => self.set_notice(true, format!("重命名会话失败: {e:#}"), cx),
                }
            }
            RenameTarget::File { path, .. } => {
                if self.is_path_readonly_in_active_ws(&path) {
                    self.set_notice(true, "参考仓库只读文件禁止重命名", cx);
                    return;
                }
                if new_name.contains(['/', '\\']) || new_name == "." || new_name == ".." {
                    self.set_notice(true, "文件名不能包含路径分隔符", cx);
                    return;
                }
                let Some(parent) = path.parent() else {
                    return;
                };
                let target_path = parent.join(&new_name);
                if target_path == path {
                    self.rename_target = None;
                    cx.notify();
                    return;
                }
                if target_path.exists() {
                    self.set_notice(true, format!("目标已存在: {new_name}"), cx);
                    return;
                }
                match fs::rename(&path, &target_path) {
                    Ok(()) => {
                        for tab in &mut self.open_files {
                            if tab.path == path {
                                tab.path = target_path.clone();
                            }
                        }
                        if self.current_file.as_ref() == Some(&path) {
                            self.current_file = Some(target_path.clone());
                            let lang = editor_lang_for_path(&target_path);
                            self.current_lang = lang.to_string();
                            self.code_editor
                                .update(cx, |ed, cx| ed.set_highlighter(lang, cx));
                        }
                        self.rename_target = None;
                        self.expand_tree_to_path(&target_path);
                        self.refresh_diffs(cx);
                        if let Some(ws_id) = self.active_workspace_id {
                            self.rebuild_overlay_for_workspace(ws_id, cx);
                        }
                        self.set_notice(false, format!("已重命名为: {new_name}"), cx);
                        cx.notify();
                    }
                    Err(e) => self.set_notice(true, format!("重命名失败: {e}"), cx),
                }
            }
        }
    }

    /// 后台异步删除 Worktree 工作区：首次非强制删除遇未提交/未推送保护时弹出二次确认窗口
    pub fn delete_workspace_by_id(
        &mut self,
        pid: ProjectId,
        wid: WorkspaceId,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        if self.busy_delete_ws.contains(&wid) {
            return;
        }
        let mut ws = match self
            .store
            .lock()
            .ok()
            .and_then(|s| s.get_workspace(wid).cloned())
        {
            Some(w) => w,
            None => return,
        };
        if ws.is_default_virtual() {
            self.set_notice(true, "内置「默认」虚拟空间禁止删除", cx);
            return;
        }
        let ws_name = ws.name.clone();
        self.busy_delete_ws.insert(wid);
        if force {
            for t in self.hub.workspace_terminals(wid) {
                self.hub.close_terminal(wid, &t.agent_name);
            }
        }
        cx.notify();

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    match delete_worktree_workspace_with_report(&mut ws, force) {
                        Ok(report) => Ok(report),
                        Err(e) => {
                            let guard = e
                                .chain()
                                .find_map(|c| c.downcast_ref::<RemoveGuardError>())
                                .map(|g| ForceDeleteWorkspacePrompt {
                                    ws_id: wid,
                                    ws_name: ws.name.clone(),
                                    summary: if g.reasons.is_empty() {
                                        format!("仓库 {} 存在未提交改动或未推送提交", g.repo_name)
                                    } else {
                                        g.reasons.join("；")
                                    },
                                    dirty_files: g.dirty_files.clone(),
                                    untracked_files: g.untracked_files.clone(),
                                    unpushed_commits: g.unpushed_commits,
                                    leftover_files: g.leftover_files.clone(),
                                });
                            Err((format!("{e:#}"), guard))
                        }
                    }
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                app.busy_delete_ws.remove(&wid);
                match outcome {
                    Ok(report) => {
                        if app
                            .force_delete_ws_confirm
                            .as_ref()
                            .is_some_and(|p| p.ws_id == wid)
                        {
                            app.force_delete_ws_confirm = None;
                        }
                        for t in app.hub.workspace_terminals(wid) {
                            app.hub.close_terminal(wid, &t.agent_name);
                        }
                        app.hub.clear_saved_terminals(wid);
                        if let Err(e) = app
                            .store
                            .lock()
                            .map_err(|e| anyhow::anyhow!("Store 锁异常: {e}"))
                            .and_then(|mut s| s.remove_workspace_record(wid))
                        {
                            app.set_notice(true, format!("移除工作区记录失败: {e:#}"), cx);
                            cx.notify();
                            return;
                        }
                        app.overlay_indexes.remove(&wid);
                        app.ws_git_cache.remove(&wid);
                        app.ws_open_files_cache.remove(&wid);
                        app.rail_worktree_spec_units.remove(&wid);
                        app.board_validate_reports.remove(&wid);
                        app.board_dispatch_state.remove(&wid);
                        app.board_apply_dispatch_state.remove(&wid);
                        app.pending_paused_resume_workspaces.remove(&wid);
                        app.paused_planning_resume_in_flight.remove(&wid);
                        app.last_tasks_poll_hash.remove(&wid);
                        app.refresh_rail_spec_overview(cx);
                        let _ = fs::remove_file(workspace_overlay_cache_path(&arbiter_home(), wid));
                        app.terminal_focus_handles.retain(|(w, _), _| *w != wid);
                        app.terminal_views.retain(|(w, _), _| *w != wid);
                        if app.active_workspace_id == Some(wid) {
                            let next_ws = app.workspaces_for_project(pid).first().map(|w| w.id);
                            if let Some(nw) = next_ws {
                                app.select_workspace(pid, nw, cx);
                            } else {
                                app.active_workspace_id = None;
                                app.active_terminal = None;
                                app.board_selected_artifact_id = None;
                                app.board_selected_artifact_file = None;
                                app.open_files.clear();
                                app.current_file = None;
                                app.pending_ws_file_restore = Some(None);
                                app.diff_groups.clear();
                                app.current_diff = None;
                                app.show_archive_modal = false;
                                app.archive_modal_confirm_step = ArchiveConfirmStep::default();
                                app.archive_irreversible_executed = false;
                                cx.notify();
                            }
                        }
                        let mut notice = format!("已删除工作区: {ws_name}");
                        if !report.deleted_branches.is_empty() {
                            let branches: Vec<String> = report
                                .deleted_branches
                                .iter()
                                .map(|(r, b)| format!("{r}:{b}"))
                                .collect();
                            notice.push_str(&format!("（已同步清理本地分支: {}）", branches.join("、")));
                        }
                        if !report.kept_branches.is_empty() {
                            let kept: Vec<String> = report
                                .kept_branches
                                .iter()
                                .map(|(r, b, reason)| format!("{r}:{b} [{reason}]"))
                                .collect();
                            notice.push_str(&format!("；保留分支: {}", kept.join("、")));
                        }
                        app.set_notice(false, notice, cx);
                    }
                    Err((_, Some(prompt))) if !force => {
                        app.close_all_modals();
                        app.force_delete_ws_confirm = Some(prompt);
                    }
                    Err((msg, _)) => {
                        app.set_notice(true, format!("删除工作区失败: {msg}"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 取消强制删除 Worktree 确认弹窗
    pub fn cancel_force_delete_workspace(&mut self, cx: &mut Context<Self>) {
        self.force_delete_ws_confirm = None;
        cx.notify();
    }

    /// 确认强制清理 Worktree（包含未提交更改、未推送提交与残留目录）
    pub fn confirm_force_delete_workspace(&mut self, cx: &mut Context<Self>) {
        let Some(prompt) = self.force_delete_ws_confirm.take() else {
            return;
        };
        let pid_opt = self
            .store
            .lock()
            .ok()
            .and_then(|s| s.get_workspace(prompt.ws_id).map(|w| w.project_id));
        if let Some(pid) = pid_opt {
            self.delete_workspace_by_id(pid, prompt.ws_id, true, cx);
        }
        cx.notify();
    }

    pub fn open_path_in_os(&mut self, path: &Path, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        let res = Command::new("open").arg(path).spawn();
        #[cfg(target_os = "windows")]
        let res = Command::new("explorer").arg(path).spawn();
        #[cfg(all(unix, not(target_os = "macos")))]
        let res = Command::new("xdg-open").arg(path).spawn();

        if let Err(e) = res {
            self.set_notice(true, format!("打开目录失败: {e}"), cx);
        }
    }

    pub fn copy_text_to_clipboard(&mut self, text: String, label: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.set_notice(false, format!("已复制{label}到剪贴板"), cx);
    }

    pub fn copy_terminal_session_id(
        &mut self,
        ws_id: WorkspaceId,
        agent_name: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(term) = self
            .hub
            .workspace_terminals(ws_id)
            .into_iter()
            .find(|t| t.agent_name == agent_name)
        else {
            self.set_notice(true, format!("未找到终端 @{agent_name}"), cx);
            return;
        };
        if term.provider_id == "shell" {
            self.set_notice(true, "普通 Shell 终端无 AI 会话 ID", cx);
            return;
        }
        let sid_opt = term
            .session_id()
            .or_else(|| self.hub.detect_terminal_session_now(ws_id, agent_name));
        let Some(sid) = sid_opt.filter(|s| !s.trim().is_empty()) else {
            self.set_notice(
                true,
                "当前终端尚未生成底层会话记录，请先发送消息后再复制",
                cx,
            );
            return;
        };
        let short: String = sid.chars().take(8).collect();
        self.copy_text_to_clipboard(sid, &format!("会话 ID ({short})"), cx);
    }

    /// 异步懒加载「新建工作区」单仓本地与远端分支列表
    pub fn ensure_new_ws_repo_branches_loaded(
        &mut self,
        repo_path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if self.new_ws_repo_branches_cache.contains_key(&repo_path)
            || self.new_ws_repo_branches_loading.contains(&repo_path)
        {
            return;
        }
        self.new_ws_repo_branches_loading.insert(repo_path.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let p_scan = repo_path.clone();
            let res = cx
                .background_executor()
                .spawn(async move { arbiter_git::list_repo_branches(&p_scan) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.new_ws_repo_branches_loading.remove(&repo_path);
                app.new_ws_repo_branches_cache.insert(repo_path, res);
                cx.notify();
            });
        })
        .detach();
    }

    /// 预填并打开新建/领单启动需求 Worktree 弹窗
    pub fn open_pending_specs_modal(
        &mut self,
        project_id: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_all_modals();
        self.pending_specs_modal_project_id = Some(project_id);
        self.rail_pending_filter_input.update(cx, |i, cx| {
            i.set_value("", window, cx);
            i.focus(window, cx);
        });
        cx.notify();
    }

    pub fn open_launch_spec_worktree_modal(
        &mut self,
        project_id: ProjectId,
        pending_slug: Option<String>,
        pending_source_branch: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_all_modals();
        self.active_project_id = Some(project_id);
        self.new_ws_is_worktree = true;
        self.new_ws_bind_openspec = true;
        self.new_ws_include_spec_hub = true;
        self.new_ws_selected_repos.clear();
        self.new_ws_primary_repo = None;
        self.new_ws_ref_repos.clear();
        self.new_ws_repo_base_overrides.clear();
        self.new_ws_repo_branches_cache.clear();
        self.new_ws_repo_branches_loading.clear();
        if let Some(src_branch) = pending_source_branch
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            && let Some(proj) = self.projects().into_iter().find(|p| p.id == project_id)
            && let Some(hub_cfg) = proj.spec_hub.as_ref()
        {
            let hub_key = hub_cfg
                .repo_name
                .clone()
                .or_else(|| {
                    hub_cfg
                        .path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| "spec-hub".to_string());
            self.new_ws_repo_base_overrides.insert(hub_key, src_branch);
        }
        self.new_ws_from_pending_slug = pending_slug.clone();
        let slug_val = pending_slug.unwrap_or_default();
        self.new_ws_name_input
            .update(cx, |i, cx| i.set_value(&slug_val, window, cx));
        self.new_ws_branch_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.new_ws_change_id_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.new_ws_change_desc_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.new_ws_prompt_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.show_new_workspace = true;
        cx.notify();
    }

    pub fn create_workspace_from_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.active_project() else {
            self.set_notice(true, "请先选择或导入一个根项目", cx);
            return;
        };
        let raw_name = self.new_ws_name_input.read(cx).value().trim().to_string();
        let bind_openspec = self.new_ws_is_worktree && self.new_ws_bind_openspec;
        let change_desc = self
            .new_ws_change_desc_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let name = if !raw_name.is_empty() {
            raw_name
        } else if bind_openspec && !change_desc.is_empty() {
            suggest_change_slug(&change_desc)
        } else {
            self.set_notice(true, "请输入新工作区或需求名称", cx);
            return;
        };

        let custom_prompt = self.new_ws_prompt_input.read(cx).value().trim().to_string();
        let pending_slug = self.new_ws_from_pending_slug.clone();
        let change_slug = if bind_openspec {
            let raw_slug = pending_slug.as_deref().unwrap_or(&name).trim();
            if !raw_slug.is_empty()
                && raw_slug
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                Some(raw_slug.to_string())
            } else {
                Some(suggest_change_slug(&name))
            }
        } else {
            None
        };
        let change_id_raw = self
            .new_ws_change_id_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let change_id = (!change_id_raw.is_empty()).then_some(change_id_raw);

        if bind_openspec && project.branch_naming.needs_change_id() && change_id.is_none() {
            self.set_notice(
                true,
                "当前项目分支命名模板包含 {change_id}，请先填写需求单号",
                cx,
            );
            return;
        }

        let created = if self.new_ws_is_worktree {
            let branch_raw = self.new_ws_branch_input.read(cx).value().trim().to_string();
            let branch_opt = (!branch_raw.is_empty()).then_some(branch_raw);
            let mut plans: Vec<RepoMountPlan> = Vec::new();
            let mut hub_repo_name_added: Option<String> = None;

            if bind_openspec
                && let Some(hub_cfg) = project.spec_hub.as_ref()
                && hub_cfg.mode == SpecHubMode::BranchPr
                && self.new_ws_include_spec_hub
            {
                let hub_dir_name = hub_cfg
                    .repo_name
                    .clone()
                    .or_else(|| {
                        hub_cfg
                            .path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .map(str::to_string)
                    })
                    .unwrap_or_else(|| "spec-hub".to_string());
                let is_git_hub = hub_cfg.repo_name.is_some() || hub_cfg.path.join(".git").exists();
                if is_git_hub {
                    hub_repo_name_added = Some(hub_dir_name.clone());
                    plans.push(RepoMountPlan {
                        repo_query: hub_dir_name.clone(),
                        base_override: self.new_ws_repo_base_overrides.get(&hub_dir_name).cloned(),
                        branch_override: branch_opt.clone(),
                        is_spec_hub: true,
                        origin_override: if hub_cfg.repo_name.is_none() {
                            Some(hub_cfg.path.clone())
                        } else {
                            None
                        },
                    });
                }
            }

            for rname in &self.new_ws_selected_repos {
                if hub_repo_name_added.as_deref() == Some(rname.as_str()) {
                    continue;
                }
                plans.push(RepoMountPlan {
                    repo_query: rname.clone(),
                    base_override: self.new_ws_repo_base_overrides.get(rname).cloned(),
                    branch_override: branch_opt.clone(),
                    is_spec_hub: project
                        .spec_hub
                        .as_ref()
                        .and_then(|h| h.repo_name.as_deref())
                        == Some(rname.as_str()),
                    origin_override: None,
                });
            }

            let container_name = change_slug.as_deref().unwrap_or(&name);
            create_spec_worktree_workspace(
                &project,
                container_name,
                change_slug.as_deref(),
                change_id.as_deref(),
                branch_opt.as_deref(),
                &plans,
            )
            .map(|mut ws| {
                ws.name = name.clone();
                ws.system_prompt = custom_prompt.clone();
                if let Some(spec) = ws.worktree_spec_mut() {
                    let biz_names: Vec<String> = spec
                        .business_repos()
                        .into_iter()
                        .map(|r| r.repo_name.clone())
                        .collect();
                    if biz_names.len() >= 2 {
                        let chosen = self
                            .new_ws_primary_repo
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty() && biz_names.iter().any(|b| b == s))
                            .map(str::to_string)
                            .or_else(|| biz_names.first().cloned());
                        spec.primary_repo = chosen;
                    }
                    let mounted_names: HashSet<&str> = spec
                        .mounted_repos
                        .iter()
                        .map(|r| r.repo_name.as_str())
                        .collect();
                    let mut refs: Vec<String> = self
                        .new_ws_ref_repos
                        .iter()
                        .filter(|r| !mounted_names.contains(r.as_str()))
                        .cloned()
                        .collect();
                    refs.sort();
                    spec.ref_repos = refs;
                }
                ws
            })
        } else {
            Ok(Workspace {
                id: Uuid::new_v4(),
                project_id: project.id,
                name: name.clone(),
                kind: WorkspaceKind::Virtual,
                is_default: false,
                system_prompt: custom_prompt.clone(),
                created_at: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0),
            })
        };

        match created {
            Ok(ws) => {
                let ws_id = ws.id;
                let ws_clone = ws.clone();
                let store_arc = self.store.clone();
                let save_res = store_arc
                    .lock()
                    .map_err(|e| anyhow::anyhow!("Store 锁异常: {e}"))
                    .and_then(|mut store| store.add_workspace(ws));
                if let Err(e) = save_res {
                    self.set_notice(true, format!("保存工作区失败: {e:#}"), cx);
                    return;
                }

                if bind_openspec && let Some(slug) = change_slug {
                    let target_root = ws_clone
                        .worktree_spec()
                        .and_then(|s| s.mounted_repos.iter().find(|r| r.is_spec_hub))
                        .map(|r| r.worktree_path.clone())
                        .or_else(|| {
                            project
                                .spec_hub
                                .as_ref()
                                .filter(|h| h.mode == SpecHubMode::MainDirect)
                                .map(|h| h.path.clone())
                        })
                        .or_else(|| {
                            ws_clone.worktree_spec().and_then(|s| {
                                s.mounted_repos
                                    .iter()
                                    .find(|r| dir_has_openspec(&r.worktree_path))
                                    .or_else(|| s.mounted_repos.first())
                                    .map(|r| r.worktree_path.clone())
                            })
                        })
                        .unwrap_or_else(|| project.root_path.clone());

                    let change_dir = target_root.join("openspec").join("changes").join(&slug);
                    if !change_dir.is_dir() {
                        let _ = create_openspec_change_ex(&target_root, &slug, false);
                    }
                    if !change_desc.is_empty() {
                        let prop_path = change_dir.join("proposal.md");
                        if !prop_path.is_file() {
                            let _ = fs::create_dir_all(&change_dir);
                            let zh_title = extract_chinese_proposal_title(&change_desc, &slug);
                            let _ = fs::write(
                                &prop_path,
                                format!("# {zh_title}\n\n## Why\n\n{change_desc}\n"),
                            );
                        }
                    }
                    let mut cfg = self.hub.workspace_flow_config(ws_id);
                    cfg.mode = FlowMode::SpecDriven;
                    cfg.spec_root = Some(target_root.clone());
                    cfg.active_change = Some(slug.clone());
                    cfg.change_id = change_id.clone();
                    self.hub.set_workspace_flow_config(ws_id, cfg);
                    self.openspec_selected_root = Some(target_root);
                    self.openspec_selected_change = Some(slug);
                }

                self.show_new_workspace = false;
                self.new_ws_selected_repos.clear();
                self.new_ws_primary_repo = None;
                self.new_ws_ref_repos.clear();
                self.new_ws_repo_base_overrides.clear();
                self.new_ws_repo_branches_cache.clear();
                self.new_ws_repo_branches_loading.clear();
                self.new_ws_from_pending_slug = None;
                self.new_ws_name_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                self.new_ws_prompt_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                self.new_ws_branch_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                self.new_ws_repo_filter_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                self.new_ws_change_id_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                self.new_ws_change_desc_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                self.select_workspace(project.id, ws_id, cx);
                self.refresh_rail_spec_overview(cx);
                self.set_notice(false, format!("已创建工作区: {name}"), cx);
            }
            Err(e) => self.set_notice(true, format!("创建工作区失败: {e:#}"), cx),
        }
    }

    pub fn is_repo_op_busy(&self, ws_id: WorkspaceId, repo_name: &str) -> bool {
        self.busy_repo_ops.contains(&(ws_id, repo_name.to_string()))
    }

    pub fn is_ws_repo_op_busy(&self, ws_id: WorkspaceId) -> bool {
        self.busy_repo_ops.iter().any(|(id, _)| *id == ws_id)
    }

    /// 仅针对 Worktree 工作区构造候选仓与自动补充配置上下文（非 Worktree 返回 None 保持零回归）
    pub fn build_repo_scope_dispatch_context(
        &self,
        ws_id: WorkspaceId,
    ) -> Option<RepoScopeDispatchContext> {
        let (ws, proj) = {
            let store = self.store.lock().ok()?;
            let ws = store.get_workspace(ws_id)?.clone();
            let proj = store.get_project(ws.project_id)?.clone();
            (ws, proj)
        };
        if !ws.is_worktree() {
            return None;
        }
        let spec = ws.worktree_spec()?;
        let mounted_names: HashSet<&str> = spec
            .mounted_repos
            .iter()
            .map(|r| r.repo_name.as_str())
            .collect();
        let spec_hub_name = proj.spec_hub.as_ref().and_then(|h| h.repo_name.as_deref());
        let ref_set: HashSet<&str> = spec.ref_repos.iter().map(String::as_str).collect();
        let mut candidate_repos = Vec::new();
        for r in &proj.discovered_repos {
            if mounted_names.contains(r.name.as_str()) {
                continue;
            }
            if spec_hub_name == Some(r.name.as_str()) {
                continue;
            }
            if spec
                .mounted_repos
                .iter()
                .any(|m| m.is_spec_hub && m.origin_repo_path == r.abs_path)
            {
                continue;
            }
            candidate_repos.push(CandidateRepoInfo {
                name: r.name.clone(),
                rel_path: r.rel_path.clone(),
                abs_path: r.abs_path.clone(),
                is_ref_repo: ref_set.contains(r.name.as_str()),
            });
        }
        let auto_mount_missing_repos = self.hub.workspace_flow_config(ws_id).auto_mount_missing_repos;
        Some(RepoScopeDispatchContext {
            candidate_repos,
            auto_mount_missing_repos,
        })
    }

    fn resolve_workspace_spec_context(
        &self,
        ws_id: WorkspaceId,
    ) -> Option<(PathBuf, String, Vec<(String, PathBuf)>, Option<String>)> {
        let (ws, proj) = {
            let store = self.store.lock().ok()?;
            let ws = store.get_workspace(ws_id)?.clone();
            let proj = store.get_project(ws.project_id)?.clone();
            (ws, proj)
        };
        let flow_cfg = self.hub.workspace_flow_config(ws_id);
        let wt_spec = ws.worktree_spec();
        let slug = if self.active_workspace_id == Some(ws_id) {
            self.openspec_snapshot
                .as_ref()
                .and_then(|s| s.selected_change.clone())
        } else {
            None
        }
        .or_else(|| {
            (flow_cfg.mode != FlowMode::Scratch)
                .then(|| {
                    flow_cfg
                        .active_change
                        .clone()
                        .or_else(|| wt_spec.and_then(|s| s.change_slug.clone()))
                })
                .flatten()
        })?;
        let spec_root = if self.active_workspace_id == Some(ws_id) {
            self.openspec_snapshot
                .as_ref()
                .and_then(|s| s.spec_root.clone())
        } else {
            None
        }
        .or_else(|| flow_cfg.spec_root.clone())
        .or_else(|| {
            wt_spec
                .and_then(|s| s.mounted_repos.iter().find(|r| r.is_spec_hub))
                .map(|r| r.worktree_path.clone())
        })
        .or_else(|| proj.spec_hub.as_ref().map(|h| h.path.clone()))
        .unwrap_or_else(|| ws.effective_dir(&proj).to_path_buf());
        let change_id = wt_spec
            .and_then(|s| s.change_id.clone())
            .or(flow_cfg.change_id);
        let mut repos = wt_spec
            .map(|s| {
                s.business_repos()
                    .into_iter()
                    .map(|r| (r.repo_name.clone(), r.worktree_path.clone()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if repos.is_empty() && wt_spec.is_none() && proj.discovered_repos.len() <= 1 {
            repos.push((proj.name.clone(), ws.effective_dir(&proj).to_path_buf()));
        }
        Some((spec_root, slug, repos, change_id))
    }

    fn sync_proposal_for_workspace(&self, ws_id: WorkspaceId) -> anyhow::Result<Vec<PathBuf>> {
        let Some((spec_root, slug, repos, change_id)) = self.resolve_workspace_spec_context(ws_id)
        else {
            return Ok(Vec::new());
        };
        let prop_file = spec_root
            .join("openspec")
            .join("changes")
            .join(&slug)
            .join("proposal.md");
        if !prop_file.is_file() || repos.is_empty() {
            return Ok(Vec::new());
        }
        sync_proposal_to_target_repos(&spec_root, &slug, &repos, change_id.as_deref())
    }

    pub fn handle_repo_topology_events(
        &mut self,
        events: Vec<RepoTopologyEvent>,
        cx: &mut Context<Self>,
    ) {
        if events.is_empty() {
            return;
        }
        let mut affected: HashMap<WorkspaceId, Vec<PathBuf>> = HashMap::new();
        let mut all_removed_paths: Vec<PathBuf> = Vec::new();
        for ev in events {
            match ev {
                RepoTopologyEvent::Mounted { workspace_id, .. } => {
                    affected.entry(workspace_id).or_default();
                }
                RepoTopologyEvent::Removed {
                    workspace_id,
                    worktree_path,
                    ..
                } => {
                    all_removed_paths.push(worktree_path.clone());
                    affected
                        .entry(workspace_id)
                        .or_default()
                        .push(worktree_path);
                }
            }
        }
        if !all_removed_paths.is_empty() {
            let lsp = self.lsp.clone();
            cx.background_executor()
                .spawn(async move {
                    for wt_path in all_removed_paths {
                        let _ = lsp.stop_repo_async(&wt_path).await;
                    }
                })
                .detach();
        }
        for (ws_id, removed_paths) in affected {
            self.on_workspace_repos_changed(ws_id, &removed_paths, cx);
        }
    }

    /// 统一收口仓库拓扑变化：同步 proposal.md、刷新终端提示词、清理已移除仓残余 Tab/目录/状态并刷新活跃 UI
    pub fn on_workspace_repos_changed(
        &mut self,
        ws_id: WorkspaceId,
        removed_paths: &[PathBuf],
        cx: &mut Context<Self>,
    ) {
        let _ = self.sync_proposal_for_workspace(ws_id);
        self.hub.refresh_workspace_prompt_files(ws_id);

        if !removed_paths.is_empty() {
            if let Some((cached_tabs, cached_active)) = self.ws_open_files_cache.get_mut(&ws_id) {
                cleanup_open_tabs_for_removed_paths(cached_tabs, removed_paths);
                if cached_active
                    .as_deref()
                    .is_some_and(|p| path_matches_any_removed_root(p, removed_paths))
                {
                    *cached_active = cached_tabs.first().map(|t| t.path.clone());
                }
            }
            if self.active_workspace_id == Some(ws_id) {
                cleanup_open_tabs_for_removed_paths(&mut self.open_files, removed_paths);
                if self.current_virtual_uri.is_none()
                    && self
                        .current_file
                        .as_deref()
                        .is_some_and(|p| path_matches_any_removed_root(p, removed_paths))
                {
                    let next_path = self.open_files.first().map(|t| t.path.clone());
                    self.current_file = None;
                    self.current_virtual_uri = None;
                    self.pending_ws_file_restore = Some(next_path);
                    self.inline_peek = None;
                    self.inline_peek_gen = self.inline_peek_gen.wrapping_add(1);
                } else if let Some(peek) = self.inline_peek.as_mut() {
                    match cleanup_inline_peek_for_removed_paths(peek, removed_paths) {
                        CleanupInlinePeekOutcome::Empty => {
                            self.inline_peek = None;
                            self.inline_peek_gen = self.inline_peek_gen.wrapping_add(1);
                        }
                        CleanupInlinePeekOutcome::PreviewInvalidated => {
                            self.inline_peek_load_selected_preview(cx);
                        }
                        CleanupInlinePeekOutcome::Unchanged => {}
                    }
                }
                self.lsp_doc_versions
                    .retain(|p, _| !path_matches_any_removed_root(p, removed_paths));
                self.lsp_synced_doc_versions
                    .retain(|p, _| !path_matches_any_removed_root(p, removed_paths));
                self.lsp_did_change_seq
                    .retain(|p, _| !path_matches_any_removed_root(p, removed_paths));
                self.doc_symbol_cache
                    .retain(|p, _| !path_matches_any_removed_root(p, removed_paths));
                self.expanded_dirs
                    .retain(|p| !path_matches_any_removed_root(p, removed_paths));
                if self
                    .selected_tree_dir
                    .as_deref()
                    .is_some_and(|p| path_matches_any_removed_root(p, removed_paths))
                {
                    self.selected_tree_dir = None;
                }
                if self
                    .breadcrumbs
                    .file_path
                    .as_deref()
                    .is_some_and(|p| path_matches_any_removed_root(p, removed_paths))
                {
                    self.breadcrumbs = Default::default();
                }
            }
        }

        if self.active_workspace_id == Some(ws_id) {
            self.refresh_openspec_snapshot(cx);
            self.rebuild_overlay_for_workspace(ws_id, cx);
            self.refresh_diffs(cx);
            self.refresh_rail_spec_overview(cx);
        }
        cx.notify();
    }

    pub fn mount_sub_repo(&mut self, repo_name: String, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        self.mount_sub_repos_batch(ws_id, vec![repo_name], None, false, None, None, None, cx);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn mount_sub_repos_batch(
        &mut self,
        ws_id: WorkspaceId,
        repo_names: Vec<String>,
        suggestion_id: Option<String>,
        resume_after_done: bool,
        source_agent: Option<String>,
        after_plan_bundle: Option<(Option<String>, AnyWindowHandle)>,
        wh: Option<AnyWindowHandle>,
        cx: &mut Context<Self>,
    ) {
        let mut unique_repos = Vec::new();
        for name in repo_names {
            let clean = name.trim().to_string();
            if !clean.is_empty()
                && !self.is_repo_op_busy(ws_id, &clean)
                && !unique_repos.contains(&clean)
            {
                unique_repos.push(clean);
            }
        }
        if unique_repos.is_empty() {
            return;
        }
        for name in &unique_repos {
            self.busy_repo_ops.insert((ws_id, name.clone()));
        }
        cx.notify();

        let store = self.store.clone();
        let hub = self.hub.clone();
        let repos_bg = unique_repos.clone();
        let repos_done = unique_repos;

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let op_lock = hub.repo_op_lock(ws_id);
                    let _op_guard = op_lock.lock().unwrap_or_else(|e| e.into_inner());

                    let (mut ws, proj) = {
                        let Ok(s) = store.lock() else {
                            anyhow::bail!("Store 锁异常");
                        };
                        let ws = s
                            .get_workspace(ws_id)
                            .cloned()
                            .ok_or_else(|| anyhow::anyhow!("未找到工作区"))?;
                        let proj = s
                            .get_project(ws.project_id)
                            .cloned()
                            .ok_or_else(|| anyhow::anyhow!("未找到根项目"))?;
                        (ws, proj)
                    };

                    let added = add_sub_repos(&proj, &mut ws, &repos_bg, None)?;
                    let updated_spec = ws.worktree_spec().cloned();
                    {
                        let Ok(mut s) = store.lock() else {
                            anyhow::bail!("Store 锁异常");
                        };
                        let mut latest_ws = s
                            .get_workspace(ws_id)
                            .cloned()
                            .ok_or_else(|| anyhow::anyhow!("未找到工作区"))?;
                        if let WorkspaceKind::Physical {
                            worktree_spec: dst_spec,
                            ..
                        } = &mut latest_ws.kind
                            && let Some(new_spec) = updated_spec
                        {
                            *dst_spec = Some(new_spec);
                        }
                        s.update_workspace(latest_ws)?;
                    }
                    Ok::<Vec<String>, anyhow::Error>(
                        added.into_iter().map(|r| r.repo_name).collect(),
                    )
                })
                .await;

            let mut post_plan_bundle: Option<(Option<String>, AnyWindowHandle)> = None;
            let mut post_resume_target: Option<(Option<String>, AnyWindowHandle)> = None;
            let _ = this.update(cx, |app, cx| {
                for name in &repos_done {
                    app.busy_repo_ops.remove(&(ws_id, name.clone()));
                }
                match res {
                    Ok(added_names) => {
                        if let Some(sid) = suggestion_id.as_deref() {
                            let _ = app.hub.update_repo_scope_suggestion_status(
                                ws_id,
                                sid,
                                RepoScopeSuggestionStatus::Applied,
                            );
                        }
                        for rname in &added_names {
                            app.hub
                                .converge_repo_scope_suggestions_for_repo(ws_id, rname, true);
                        }
                        app.on_workspace_repos_changed(ws_id, &[], cx);
                        let joined = if added_names.is_empty() {
                            repos_done.join("、")
                        } else {
                            added_names.join("、")
                        };
                        app.set_notice(false, format!("已挂载子仓库 {joined} 到当前 Worktree"), cx);

                        if let Some(plan) = after_plan_bundle {
                            if !app.is_ws_repo_op_busy(ws_id) {
                                app.pending_paused_resume_workspaces.remove(&ws_id);
                            }
                            post_plan_bundle = Some(plan);
                        } else {
                            post_resume_target = app.finish_repo_op_paused_resume(
                                ws_id,
                                true,
                                resume_after_done,
                                source_agent,
                                wh,
                            );
                        }
                    }
                    Err(e) => {
                        app.set_notice(true, format!("挂载子仓库失败: {e:#}"), cx);
                        post_resume_target = app.finish_repo_op_paused_resume(
                            ws_id,
                            false,
                            resume_after_done,
                            source_agent,
                            wh,
                        );
                    }
                }
                cx.notify();
            });
            if let Some((user_brief, plan_wh)) = post_plan_bundle {
                let _ = plan_wh.update(cx, |_, window, cx| {
                    if let Some(ent) = this.upgrade() {
                        let _ = ent.update(cx, |app2, cx| {
                            if app2.active_workspace_id == Some(ws_id) {
                                app2.dispatch_openspec_plan_bundle_inner(
                                    user_brief, true, window, cx,
                                );
                            }
                        });
                    }
                });
            } else if let Some((src_agent, handle)) = post_resume_target {
                let _ = handle.update(cx, |_, window, cx| {
                    if let Some(ent) = this.upgrade() {
                        let _ = ent.update(cx, |app2, cx| {
                            app2.trigger_paused_planning_resume(ws_id, src_agent, window, cx);
                        });
                    }
                });
            }
        })
        .detach();
    }

    pub fn unmount_sub_repo(&mut self, repo_name: String, force: bool, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        self.unmount_or_convert_sub_repo_internal(
            ws_id,
            repo_name,
            force,
            force,
            false,
            None,
            None,
            false,
            None,
            None,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn unmount_sub_repo_ex(
        &mut self,
        ws_id: WorkspaceId,
        repo_name: String,
        force: bool,
        allow_last_business_repo: bool,
        suggestion_id: Option<String>,
        confirmed_clean_dir: Option<String>,
        resume_after_done: bool,
        source_agent: Option<String>,
        wh: Option<AnyWindowHandle>,
        cx: &mut Context<Self>,
    ) {
        self.unmount_or_convert_sub_repo_internal(
            ws_id,
            repo_name,
            force,
            allow_last_business_repo,
            false,
            suggestion_id,
            confirmed_clean_dir,
            resume_after_done,
            source_agent,
            wh,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn convert_sub_repo_to_ref(
        &mut self,
        ws_id: WorkspaceId,
        repo_name: String,
        suggestion_id: Option<String>,
        confirmed_clean_dir: Option<String>,
        resume_after_done: bool,
        source_agent: Option<String>,
        wh: Option<AnyWindowHandle>,
        cx: &mut Context<Self>,
    ) {
        self.unmount_or_convert_sub_repo_internal(
            ws_id,
            repo_name,
            false,
            false,
            true,
            suggestion_id,
            confirmed_clean_dir,
            resume_after_done,
            source_agent,
            wh,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn unmount_or_convert_sub_repo_internal(
        &mut self,
        ws_id: WorkspaceId,
        repo_name: String,
        force: bool,
        allow_last_business_repo: bool,
        convert_to_ref: bool,
        suggestion_id: Option<String>,
        confirmed_clean_dir: Option<String>,
        resume_after_done: bool,
        source_agent: Option<String>,
        wh: Option<AnyWindowHandle>,
        cx: &mut Context<Self>,
    ) {
        let clean_name = repo_name.trim().to_string();
        if clean_name.is_empty() || self.is_repo_op_busy(ws_id, &clean_name) {
            return;
        }
        self.busy_repo_ops.insert((ws_id, clean_name.clone()));
        cx.notify();

        let flow_cfg = self.hub.workspace_flow_config(ws_id);
        let active_slug = (flow_cfg.mode != FlowMode::Scratch)
            .then(|| flow_cfg.active_change.clone())
            .flatten();
        let flow_change_id = flow_cfg.change_id;
        let store = self.store.clone();
        let hub = self.hub.clone();
        let lsp = self.lsp.clone();
        let repo_bg = clean_name.clone();
        let repo_done = clean_name;

        enum UnmountOutcome {
            Removed {
                removed_path: PathBuf,
            },
            NeedsConfirm {
                files: Vec<String>,
                change_rel_dir: String,
            },
            GuardBlocked(RemoveGuardError),
        }

        cx.spawn(async move |this, cx| {
            let res: anyhow::Result<UnmountOutcome> = cx
                .background_executor()
                .spawn(async move {
                    let op_lock = hub.repo_op_lock(ws_id);
                    let (target_wt_path, clean_dir) = {
                        let _op_guard = op_lock.lock().unwrap_or_else(|e| e.into_inner());
                        let ws = {
                            let Ok(s) = store.lock() else {
                                anyhow::bail!("Store 锁异常");
                            };
                            s.get_workspace(ws_id)
                                .cloned()
                                .ok_or_else(|| anyhow::anyhow!("未找到工作区"))?
                        };

                        let (
                            target_wt_path,
                            is_spec_hub,
                            business_repo_count,
                            active_change_rel_dir,
                        ) = {
                            let spec = ws.worktree_spec().ok_or_else(|| {
                                anyhow::anyhow!("工作区 {} 不是 Worktree 容器", ws.name)
                            })?;
                            let target = spec
                                .mounted_repos
                                .iter()
                                .find(|r| r.repo_name == repo_bg)
                                .ok_or_else(|| {
                                    anyhow::anyhow!(
                                        "Worktree {} 中未挂载子仓库: {}",
                                        ws.name,
                                        repo_bg
                                    )
                                })?;
                            let biz_count = spec.business_repos().len();
                            let eff_slug = active_slug
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .or_else(|| {
                                    spec.change_slug
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                });
                            let eff_cid = spec.change_id.as_deref().or(flow_change_id.as_deref());
                            let rel_dir = eff_slug.and_then(|slug| {
                                let sub_dir = resolve_subrepo_change_dir(
                                    &target.worktree_path,
                                    slug,
                                    eff_cid,
                                );
                                sub_dir
                                    .strip_prefix(&target.worktree_path)
                                    .ok()
                                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                            });
                            (target.worktree_path.clone(), target.is_spec_hub, biz_count, rel_dir)
                        };

                        if is_spec_hub {
                            anyhow::bail!("需求总仓 {repo_bg} 禁止从 Worktree 中卸载");
                        }
                        if !allow_last_business_repo && business_repo_count <= 1 {
                            anyhow::bail!(
                                "工作区 {} 至少需要保留一个业务子仓库，不能移除最后一个业务仓 {}",
                                ws.name,
                                repo_bg
                            );
                        }

                        let clean_dir = if force {
                            None
                        } else if confirmed_clean_dir.is_some() {
                            confirmed_clean_dir
                        } else if target_wt_path.exists() {
                            match inspect_repo_remove_readiness(
                                &target_wt_path,
                                active_change_rel_dir.as_deref(),
                            ) {
                                RepoRemoveReadiness::Clean => None,
                                RepoRemoveReadiness::AutoSyncedProposalOnly => active_change_rel_dir,
                                RepoRemoveReadiness::HasGeneratedPlanDocsOnly(files) => {
                                    return Ok(UnmountOutcome::NeedsConfirm {
                                        files,
                                        change_rel_dir: active_change_rel_dir.unwrap_or_default(),
                                    });
                                }
                                RepoRemoveReadiness::HasBusinessChanges(guard) => {
                                    return Ok(UnmountOutcome::GuardBlocked(guard));
                                }
                            }
                        } else {
                            None
                        };

                        (target_wt_path, clean_dir)
                    };

                    if target_wt_path.exists() {
                        let _ = lsp.stop_repo_async(&target_wt_path).await;
                    }

                    let _op_guard = op_lock.lock().unwrap_or_else(|e| e.into_inner());
                    let mut ws = {
                        let Ok(s) = store.lock() else {
                            anyhow::bail!("Store 锁异常");
                        };
                        s.get_workspace(ws_id)
                            .cloned()
                            .ok_or_else(|| anyhow::anyhow!("未找到工作区"))?
                    };
                    if let Some(spec) = ws.worktree_spec()
                        && !spec.mounted_repos.iter().any(|r| r.repo_name == repo_bg)
                    {
                        return Ok(UnmountOutcome::Removed {
                            removed_path: target_wt_path,
                        });
                    }

                    let removed_path = match remove_sub_repo_with_options(
                        &mut ws,
                        &repo_bg,
                        RemoveSubRepoOptions {
                            force,
                            allow_spec_hub: false,
                            allow_last_business_repo,
                            clean_untracked_change_dir: clean_dir,
                        },
                    ) {
                        Ok(p) => p,
                        Err(e) => {
                            if let Some(guard) =
                                e.chain().find_map(|c| c.downcast_ref::<RemoveGuardError>())
                            {
                                return Ok(UnmountOutcome::GuardBlocked(guard.clone()));
                            }
                            return Err(e);
                        }
                    };

                    let updated_spec = ws.worktree_spec().cloned();
                    {
                        let Ok(mut s) = store.lock() else {
                            anyhow::bail!("Store 锁异常");
                        };
                        let mut latest_ws = s
                            .get_workspace(ws_id)
                            .cloned()
                            .ok_or_else(|| anyhow::anyhow!("未找到工作区"))?;
                        if let WorkspaceKind::Physical {
                            worktree_spec: dst_spec,
                            ..
                        } = &mut latest_ws.kind
                            && let Some(new_spec) = updated_spec
                        {
                            *dst_spec = Some(new_spec);
                        }
                        s.update_workspace(latest_ws)?;
                        if convert_to_ref {
                            let _ = s.add_worktree_ref_repo(ws_id, &repo_bg)?;
                        }
                    }

                    Ok(UnmountOutcome::Removed { removed_path })
                })
                .await;

            let mut post_resume_target: Option<(Option<String>, AnyWindowHandle)> = None;
            let _ = this.update(cx, |app, cx| {
                app.busy_repo_ops.remove(&(ws_id, repo_done.clone()));
                match res {
                    Ok(UnmountOutcome::NeedsConfirm {
                        files,
                        change_rel_dir,
                    }) => {
                        app.pending_repo_remove_confirm = Some(PendingRepoRemoveConfirm {
                            ws_id,
                            repo_name: repo_done.clone(),
                            convert_to_ref,
                            suggestion_id,
                            files,
                            change_rel_dir,
                            resume_after_done,
                            source_agent: source_agent.clone(),
                        });
                        post_resume_target = app.finish_repo_op_paused_resume(
                            ws_id,
                            false,
                            resume_after_done,
                            source_agent,
                            wh,
                        );
                    }
                    Ok(UnmountOutcome::GuardBlocked(guard)) => {
                        app.set_notice(true, format_remove_guard_error(&guard), cx);
                        post_resume_target = app.finish_repo_op_paused_resume(
                            ws_id,
                            false,
                            resume_after_done,
                            source_agent,
                            wh,
                        );
                    }
                    Ok(UnmountOutcome::Removed { removed_path }) => {
                        if app
                            .pending_repo_remove_confirm
                            .as_ref()
                            .is_some_and(|c| c.ws_id == ws_id && c.repo_name == repo_done)
                        {
                            app.pending_repo_remove_confirm = None;
                        }
                        app.hub
                            .converge_repo_scope_suggestions_for_repo(ws_id, &repo_done, false);
                        if convert_to_ref
                            && let Some(sid) = suggestion_id.as_deref()
                        {
                            let _ = app.hub.update_repo_scope_suggestion_status(
                                ws_id,
                                sid,
                                RepoScopeSuggestionStatus::ConvertedToRef,
                            );
                        }
                        app.on_workspace_repos_changed(ws_id, &[removed_path.clone()], cx);
                        if convert_to_ref {
                            app.set_notice(
                                false,
                                format!("已将子仓库 {repo_done} 移除 Worktree 并转为只读参考仓"),
                                cx,
                            );
                        } else {
                            app.set_notice(
                                false,
                                format!("已卸载子仓库 {repo_done} ({})", removed_path.display()),
                                cx,
                            );
                        }
                        post_resume_target = app.finish_repo_op_paused_resume(
                            ws_id,
                            true,
                            resume_after_done,
                            source_agent,
                            wh,
                        );
                    }
                    Err(e) => {
                        app.set_notice(true, format!("{e:#}"), cx);
                        post_resume_target = app.finish_repo_op_paused_resume(
                            ws_id,
                            false,
                            resume_after_done,
                            source_agent,
                            wh,
                        );
                    }
                }
                cx.notify();
            });
            if let Some((src_agent, handle)) = post_resume_target {
                let _ = handle.update(cx, |_, window, cx| {
                    if let Some(ent) = this.upgrade() {
                        let _ = ent.update(cx, |app2, cx| {
                            app2.trigger_paused_planning_resume(ws_id, src_agent, window, cx);
                        });
                    }
                });
            }
        })
        .detach();
    }

    pub fn confirm_pending_repo_remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(confirm) = self.pending_repo_remove_confirm.take() else {
            return;
        };
        let wh = Some(window.window_handle());
        if confirm.convert_to_ref {
            self.convert_sub_repo_to_ref(
                confirm.ws_id,
                confirm.repo_name,
                confirm.suggestion_id,
                Some(confirm.change_rel_dir),
                confirm.resume_after_done,
                confirm.source_agent,
                wh,
                cx,
            );
        } else {
            self.unmount_sub_repo_ex(
                confirm.ws_id,
                confirm.repo_name,
                false,
                false,
                confirm.suggestion_id,
                Some(confirm.change_rel_dir),
                confirm.resume_after_done,
                confirm.source_agent,
                wh,
                cx,
            );
        }
    }

    pub fn cancel_pending_repo_remove(&mut self, cx: &mut Context<Self>) {
        self.pending_repo_remove_confirm = None;
        cx.notify();
    }

    pub fn add_worktree_ref_repo_action(
        &mut self,
        ws_id: WorkspaceId,
        repo_name: String,
        suggestion_id: Option<String>,
        resume_after_done: bool,
        source_agent: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let res = self
            .store
            .lock()
            .map_err(|e| anyhow::anyhow!("Store 锁异常: {e}"))
            .and_then(|mut s| s.add_worktree_ref_repo(ws_id, &repo_name));
        match res {
            Ok(_) => {
                if let Some(sid) = suggestion_id.as_deref() {
                    let _ = self.hub.update_repo_scope_suggestion_status(
                        ws_id,
                        sid,
                        RepoScopeSuggestionStatus::ConvertedToRef,
                    );
                }
                self.hub.refresh_workspace_prompt_files(ws_id);
                if self.active_workspace_id == Some(ws_id) {
                    self.refresh_openspec_snapshot(cx);
                }
                self.set_notice(false, format!("已将 {repo_name} 设为只读参考仓"), cx);
                if resume_after_done {
                    self.maybe_resume_paused_planning(ws_id, source_agent, window, cx);
                }
            }
            Err(e) => self.set_notice(true, format!("设置参考仓失败: {e:#}"), cx),
        }
        cx.notify();
    }

    pub fn remove_worktree_ref_repo_action(
        &mut self,
        ws_id: WorkspaceId,
        repo_name: String,
        cx: &mut Context<Self>,
    ) {
        let res = self
            .store
            .lock()
            .map_err(|e| anyhow::anyhow!("Store 锁异常: {e}"))
            .and_then(|mut s| s.remove_worktree_ref_repo(ws_id, &repo_name));
        match res {
            Ok(_) => {
                self.hub.refresh_workspace_prompt_files(ws_id);
                if self.active_workspace_id == Some(ws_id) {
                    self.refresh_openspec_snapshot(cx);
                }
                self.set_notice(false, format!("已取消 {repo_name} 的只读参考仓标记"), cx);
            }
            Err(e) => self.set_notice(true, format!("取消参考仓失败: {e:#}"), cx),
        }
        cx.notify();
    }

    pub fn toggle_auto_mount_missing_repos(
        &mut self,
        ws_id: WorkspaceId,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        match self.hub.set_auto_mount_missing_repos(ws_id, enabled) {
            Ok(()) => {
                self.set_notice(
                    false,
                    if enabled {
                        "已开启「自动补充漏选仓」（AI 确认需改代码的候选仓可自动挂载并一次出齐方案）"
                    } else {
                        "已切换为「手动确认模式」（AI 发现漏选仓将暂停等待您确认范围后再继续）"
                    },
                    cx,
                );
            }
            Err(e) => self.set_notice(true, format!("更新自动补充开关失败: {e:#}"), cx),
        }
        cx.notify();
    }

    pub fn apply_repo_scope_suggestion_mount(
        &mut self,
        ws_id: WorkspaceId,
        suggestion_id: String,
        repo_name: String,
        paused_planning: bool,
        source_agent: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.mount_sub_repos_batch(
            ws_id,
            vec![repo_name],
            Some(suggestion_id),
            paused_planning,
            source_agent,
            None,
            Some(window.window_handle()),
            cx,
        );
    }

    pub fn apply_repo_scope_suggestion_ref(
        &mut self,
        ws_id: WorkspaceId,
        suggestion_id: String,
        repo_name: String,
        paused_planning: bool,
        source_agent: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_worktree_ref_repo_action(
            ws_id,
            repo_name,
            Some(suggestion_id),
            paused_planning,
            source_agent,
            window,
            cx,
        );
    }

    pub fn revert_auto_mounted_suggestion(
        &mut self,
        ws_id: WorkspaceId,
        suggestion_id: String,
        repo_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.unmount_sub_repo_ex(
            ws_id,
            repo_name,
            false,
            false,
            Some(suggestion_id),
            None,
            false,
            None,
            Some(window.window_handle()),
            cx,
        );
    }

    pub fn remove_redundant_repo_suggestion(
        &mut self,
        ws_id: WorkspaceId,
        suggestion_id: String,
        repo_name: String,
        convert_to_ref: bool,
        paused_planning: bool,
        source_agent: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let wh = Some(window.window_handle());
        if convert_to_ref {
            self.convert_sub_repo_to_ref(
                ws_id,
                repo_name,
                Some(suggestion_id),
                None,
                paused_planning,
                source_agent,
                wh,
                cx,
            );
        } else {
            self.unmount_sub_repo_ex(
                ws_id,
                repo_name,
                false,
                false,
                Some(suggestion_id),
                None,
                paused_planning,
                source_agent,
                wh,
                cx,
            );
        }
    }

    pub fn dismiss_repo_scope_suggestion(
        &mut self,
        ws_id: WorkspaceId,
        suggestion_id: String,
        paused_planning: bool,
        source_agent: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(e) = self.hub.update_repo_scope_suggestion_status(
            ws_id,
            &suggestion_id,
            RepoScopeSuggestionStatus::Dismissed,
        ) {
            self.set_notice(true, format!("更新建议状态失败: {e:#}"), cx);
            return;
        }
        if paused_planning {
            self.maybe_resume_paused_planning(ws_id, source_agent, window, cx);
        }
        cx.notify();
    }

    pub fn acknowledge_repo_scope_suggestion(
        &mut self,
        ws_id: WorkspaceId,
        suggestion_id: String,
        cx: &mut Context<Self>,
    ) {
        if let Err(e) = self.hub.update_repo_scope_suggestion_status(
            ws_id,
            &suggestion_id,
            RepoScopeSuggestionStatus::Dismissed,
        ) {
            self.set_notice(true, format!("确认建议失败: {e:#}"), cx);
        }
        cx.notify();
    }

    pub fn resume_paused_planning_now(
        &mut self,
        ws_id: WorkspaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_ws_repo_op_busy(ws_id) {
            self.set_notice(true, "正在执行子仓库变更，请等待完成后再续跑", cx);
            cx.notify();
            return;
        }
        if self.paused_planning_resume_in_flight.contains(&ws_id) {
            self.set_notice(false, "正在准备续跑规划指令，请稍候", cx);
            cx.notify();
            return;
        }
        self.pending_paused_resume_workspaces.remove(&ws_id);
        let overlay = self.hub.flow_get_overlay(ws_id);
        let mut preferred_agent = None;
        let pending_paused_ids: Vec<String> = overlay
            .repo_scope_suggestions
            .iter()
            .filter(|s| s.status == RepoScopeSuggestionStatus::Pending && s.paused_planning)
            .map(|s| {
                if preferred_agent.is_none() {
                    preferred_agent = s.source_agent.clone();
                }
                s.id.clone()
            })
            .collect();
        for sid in pending_paused_ids {
            let _ = self.hub.update_repo_scope_suggestion_status(
                ws_id,
                &sid,
                RepoScopeSuggestionStatus::Dismissed,
            );
        }
        self.trigger_paused_planning_resume(ws_id, preferred_agent, window, cx);
    }

    fn finish_repo_op_paused_resume(
        &mut self,
        ws_id: WorkspaceId,
        op_succeeded: bool,
        resume_after_done: bool,
        source_agent: Option<String>,
        wh: Option<AnyWindowHandle>,
    ) -> Option<(Option<String>, AnyWindowHandle)> {
        let ws_busy = self.is_ws_repo_op_busy(ws_id);
        let has_remaining = has_remaining_paused_suggestions(
            &self.hub.flow_get_overlay(ws_id).repo_scope_suggestions,
        );
        let in_flight = self.paused_planning_resume_in_flight.contains(&ws_id);
        let pending_entry = if !ws_busy && !in_flight {
            self.pending_paused_resume_workspaces.remove(&ws_id)
        } else {
            None
        };
        let pending_agent = pending_entry.as_ref().map(|(agent, _)| agent.clone());
        let pending_wh = pending_entry.and_then(|(_, handle)| handle);

        match decide_paused_planning_resume(
            ws_busy,
            has_remaining,
            in_flight,
            op_succeeded,
            resume_after_done,
            source_agent.clone(),
            pending_agent,
        ) {
            PausedPlanningResumeDecision::DeferWhileBusy => {
                let entry = self
                    .pending_paused_resume_workspaces
                    .entry(ws_id)
                    .or_insert((None, None));
                if entry.0.as_deref().is_none_or(|s| s.trim().is_empty()) {
                    entry.0 = source_agent;
                }
                if entry.1.is_none() {
                    entry.1 = wh;
                }
                None
            }
            PausedPlanningResumeDecision::ResumeNow {
                source_agent: resolved_agent,
            } => {
                let target_wh = wh.or(pending_wh)?;
                Some((resolved_agent, target_wh))
            }
            PausedPlanningResumeDecision::Noop => None,
        }
    }

    fn maybe_resume_paused_planning(
        &mut self,
        ws_id: WorkspaceId,
        preferred_source_agent: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let overlay = self.hub.flow_get_overlay(ws_id);
        let has_remaining = has_remaining_paused_suggestions(&overlay.repo_scope_suggestions);
        let ws_busy = self.is_ws_repo_op_busy(ws_id);
        let in_flight = self.paused_planning_resume_in_flight.contains(&ws_id);
        match decide_paused_planning_resume(
            ws_busy,
            has_remaining,
            in_flight,
            true,
            true,
            preferred_source_agent.clone(),
            None,
        ) {
            PausedPlanningResumeDecision::DeferWhileBusy => {
                let entry = self
                    .pending_paused_resume_workspaces
                    .entry(ws_id)
                    .or_insert((None, None));
                if entry.0.as_deref().is_none_or(|s| s.trim().is_empty()) {
                    entry.0 = preferred_source_agent;
                }
                if entry.1.is_none() {
                    entry.1 = Some(window.window_handle());
                }
            }
            PausedPlanningResumeDecision::ResumeNow { source_agent } => {
                self.pending_paused_resume_workspaces.remove(&ws_id);
                self.trigger_paused_planning_resume(ws_id, source_agent, window, cx);
            }
            PausedPlanningResumeDecision::Noop => {}
        }
    }

    pub fn trigger_paused_planning_resume(
        &mut self,
        ws_id: WorkspaceId,
        preferred_source_agent: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_ws_repo_op_busy(ws_id) {
            self.set_notice(true, "正在执行子仓库变更，请等待完成后再续跑", cx);
            cx.notify();
            return;
        }
        if self.paused_planning_resume_in_flight.contains(&ws_id) {
            return;
        }
        if has_remaining_paused_suggestions(&self.hub.flow_get_overlay(ws_id).repo_scope_suggestions)
        {
            return;
        }
        let Some((root, change, business_repos, change_id)) =
            self.resolve_workspace_spec_context(ws_id)
        else {
            self.set_notice(true, "当前工作区未绑定活跃 OpenSpec 变更，无法续跑规划", cx);
            return;
        };
        if !root.join("openspec").join("changes").join(&change).is_dir() {
            self.set_notice(true, format!("未找到 OpenSpec 变更目录: {change}"), cx);
            return;
        }
        let is_worktree = self
            .store
            .lock()
            .ok()
            .and_then(|s| s.get_workspace(ws_id).map(|w| w.is_worktree()))
            .unwrap_or(false);
        if is_worktree && business_repos.is_empty() {
            self.show_design_repo_adjust_popover = true;
            self.set_notice(
                true,
                "当前 Worktree 未挂载任何业务子仓，请先挂载至少 1 个业务子仓后再续跑规划",
                cx,
            );
            cx.notify();
            return;
        }
        if let Err(e) = self.sync_proposal_for_workspace(ws_id) {
            self.set_notice(true, format!("同步 proposal.md 至目标业务仓失败: {e:#}"), cx);
            return;
        }

        let (ref_repos, primary_repo) = {
            let Ok(s) = self.store.lock() else {
                self.set_notice(true, "Store 锁异常", cx);
                return;
            };
            let ws_opt = s.get_workspace(ws_id);
            let proj_opt = ws_opt.and_then(|w| s.get_project(w.project_id));
            let spec_opt = ws_opt.and_then(|w| w.worktree_spec());
            let primary = spec_opt.and_then(|sp| sp.resolved_primary_repo());
            let refs = spec_opt
                .zip(proj_opt)
                .map(|(sp, proj)| {
                    sp.ref_repos
                        .iter()
                        .filter_map(|rname| {
                            proj.discovered_repos
                                .iter()
                                .find(|m| m.name == *rname)
                                .map(|m| (m.name.clone(), m.abs_path.clone()))
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            (refs, primary)
        };

        let source_candidate = preferred_source_agent
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.hub
                    .flow_get_overlay(ws_id)
                    .repo_scope_suggestions
                    .iter()
                    .rev()
                    .find_map(|s| s.source_agent.clone())
            })
            .or_else(|| {
                self.board_dispatch_state
                    .get(&ws_id)
                    .and_then(|d| d.target_agent.clone())
            });
        let choice = match source_candidate {
            Some(agent)
                if self.hub.workspace_terminals(ws_id).into_iter().any(|t| {
                    t.is_alive() && t.provider_id != "shell" && t.agent_name == agent
                }) =>
            {
                BoardSessionChoice::Existing(agent)
            }
            _ => BoardSessionChoice::NewSession(None),
        };

        let scope_ctx = self.build_repo_scope_dispatch_context(ws_id);
        let prompt_dir = arbiter_home()
            .join("workspaces")
            .join(ws_id.to_string())
            .join("prompts");
        let root_for_title = root.clone();
        let change_for_title = change.clone();
        let wh = window.window_handle();

        self.pending_paused_resume_workspaces.remove(&ws_id);
        self.paused_planning_resume_in_flight.insert(ws_id);
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    prepare_openspec_plan_bundle_dispatch_with_scope(
                        &root,
                        &change,
                        &prompt_dir,
                        None,
                        &business_repos,
                        &ref_repos,
                        primary_repo.as_deref(),
                        change_id.as_deref(),
                        scope_ctx.as_ref(),
                    )
                })
                .await;
            let prepared_msg = this
                .update(cx, |app, cx| {
                    app.paused_planning_resume_in_flight.remove(&ws_id);
                    match res {
                        Ok((_, short_msg)) => {
                            if app.is_ws_repo_op_busy(ws_id)
                                || has_remaining_paused_suggestions(
                                    &app.hub.flow_get_overlay(ws_id).repo_scope_suggestions,
                                )
                            {
                                app.set_notice(
                                    true,
                                    "仓库范围在续跑准备期间发生变化，已取消本次旧快照派发，请确认后重试",
                                    cx,
                                );
                                cx.notify();
                                None
                            } else {
                                Some(short_msg)
                            }
                        }
                        Err(e) => {
                            app.set_notice(true, format!("重新生成规划指令失败: {e:#}"), cx);
                            cx.notify();
                            None
                        }
                    }
                })
                .ok()
                .flatten();
            if let Some(short_msg) = prepared_msg {
                let _ = wh.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |app, cx| {
                        let Some((target_agent, newly_spawned)) = app
                            .resolve_board_dispatch_terminal(
                                ws_id,
                                BoardDispatchRole::Planner,
                                &choice,
                                window,
                                cx,
                            )
                        else {
                            return;
                        };
                        if newly_spawned {
                            app.active_tab = MainTab::Swarm;
                            app.activate_workspace_terminal(ws_id, Some(target_agent.clone()));
                            let fh = app.ensure_terminal_focus_handle(ws_id, &target_agent, cx);
                            fh.focus(window, cx);
                        }
                        let msg = if newly_spawned {
                            short_msg
                        } else {
                            format!(
                                "[仓库范围已确认，请按最新范围继续生成全套方案]\n{short_msg}"
                            )
                        };
                        match app.hub.dispatch_human_message(ws_id, &target_agent, msg) {
                            Ok(()) => {
                                app.board_dispatch_state.insert(
                                    ws_id,
                                    OpenSpecDispatchState {
                                        active_phase: Some("plan_bundle".to_string()),
                                        target_agent: Some(target_agent.clone()),
                                        dispatched_at: now_unix_i64(),
                                        ..Default::default()
                                    },
                                );
                                let zh_title = app.resolve_change_display_title(
                                    Some(&root_for_title),
                                    &change_for_title,
                                );
                                app.maybe_set_auto_chinese_session_title(
                                    ws_id,
                                    &target_agent,
                                    format!("方案规划 · {zh_title}"),
                                );
                                let _ = app.hub.flow_set_design_sync_in_progress(ws_id, true);
                                app.set_notice(
                                    false,
                                    if newly_spawned {
                                        format!(
                                            "原规划会话已离线，已自动新建 @{target_agent} 并携带最新仓库范围续跑规划"
                                        )
                                    } else {
                                        format!(
                                            "已向原会话 @{target_agent} 发送最新规划指令并续跑方案生成"
                                        )
                                    },
                                    cx,
                                );
                            }
                            Err(e) => app.set_notice(true, format!("续跑规划派发失败: {e:#}"), cx),
                        }
                        cx.notify();
                    });
                });
            }
        })
        .detach();
    }

    pub fn toggle_plan_precheck_candidate(
        &mut self,
        ws_id: WorkspaceId,
        repo_name: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(prompt) = self.plan_precheck_prompt.as_mut()
            && prompt.ws_id == ws_id
            && !prompt.selected_repos.remove(&repo_name)
        {
            prompt.selected_repos.insert(repo_name);
        }
        cx.notify();
    }

    pub fn confirm_plan_precheck_mount_and_continue(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(prompt) = self.plan_precheck_prompt.take() else {
            return;
        };
        let repos_to_mount: Vec<String> = prompt
            .candidates
            .iter()
            .filter(|c| prompt.selected_repos.contains(&c.name))
            .map(|c| c.name.clone())
            .collect();
        if repos_to_mount.is_empty() {
            self.dispatch_openspec_plan_bundle_inner(prompt.user_brief, true, window, cx);
            return;
        }
        let wh = window.window_handle();
        self.mount_sub_repos_batch(
            prompt.ws_id,
            repos_to_mount,
            None,
            false,
            None,
            Some((prompt.user_brief, wh)),
            Some(wh),
            cx,
        );
    }

    pub fn ignore_plan_precheck_and_continue(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(prompt) = self.plan_precheck_prompt.take() else {
            return;
        };
        self.dispatch_openspec_plan_bundle_inner(prompt.user_brief, true, window, cx);
    }

    pub fn cancel_plan_precheck(&mut self, cx: &mut Context<Self>) {
        self.plan_precheck_prompt = None;
        cx.notify();
    }

    /// 独立启动系统交互式 Shell 终端（与 AI Agent 解耦）
    pub fn spawn_shell_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择左侧工作区", cx);
            return;
        };
        let shell_prov = builtin_shell_provider();
        let existing = self.hub.workspace_terminals(ws_id);
        let mut idx = 1usize;
        let agent_name = loop {
            let candidate = format!("shell-{idx}");
            if !existing
                .iter()
                .any(|t| t.agent_name == candidate && t.is_alive())
            {
                break candidate;
            }
            idx += 1;
        };
        match self.hub.spawn_terminal_with_role(
            ws_id,
            agent_name,
            "worker".to_string(),
            &shell_prov,
            false,
            120,
            36,
        ) {
            Ok(term) => {
                self.activate_workspace_terminal(ws_id, Some(term.agent_name.clone()));
                let fh = self.ensure_terminal_focus_handle(ws_id, &term.agent_name, cx);
                fh.focus(window, cx);
                cx.notify();
            }
            Err(e) => self.set_notice(true, format!("启动终端失败: {e:#}"), cx),
        }
    }

    /// 自动分配终端标识与协作角色并启动 CLI 终端，立即聚焦键盘输入
    pub fn spawn_terminal_auto(
        &mut self,
        provider_override: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.spawn_terminal_with_role(provider_override, "worker", None, window, cx);
    }

    pub fn spawn_terminal_with_role(
        &mut self,
        provider_override: Option<String>,
        role_id: &str,
        preferred_name: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择左侧工作区", cx);
            return;
        };
        let available = self.plugin_host.available_providers();
        if available.is_empty() {
            self.open_cli_settings(window, cx);
            self.set_notice(true, "未检测到可用 CLI", cx);
            return;
        }
        let target_id = provider_override.unwrap_or_else(|| self.selected_provider_id.clone());
        let provider = available
            .iter()
            .find(|p| p.id == target_id)
            .cloned()
            .unwrap_or_else(|| available[0].clone());
        self.selected_provider_id = provider.id.clone();

        let existing = self.hub.workspace_terminals(ws_id);
        let role_slug = match AgentRole::from_str_lossy(role_id) {
            AgentRole::Lead => "lead",
            AgentRole::Coder => "coder",
            AgentRole::Reviewer => "reviewer",
            AgentRole::Worker => "worker",
        };
        let agent_name = if let Some(pref) = preferred_name {
            if !existing
                .iter()
                .any(|t| t.agent_name == pref && t.is_alive())
            {
                pref
            } else {
                let mut idx = 2usize;
                loop {
                    let candidate = format!("{pref}-{idx}");
                    if !existing
                        .iter()
                        .any(|t| t.agent_name == candidate && t.is_alive())
                    {
                        break candidate;
                    }
                    idx += 1;
                }
            }
        } else {
            let mut idx = 1usize;
            loop {
                let candidate = format!("{}-{idx}", provider.id);
                if !existing
                    .iter()
                    .any(|t| t.agent_name == candidate && t.is_alive())
                {
                    break candidate;
                }
                idx += 1;
            }
        };

        match self.hub.spawn_terminal_with_role(
            ws_id,
            agent_name,
            role_slug.to_string(),
            &provider,
            false,
            120,
            36,
        ) {
            Ok(term) => {
                self.activate_workspace_terminal(ws_id, Some(term.agent_name.clone()));
                let fh = self.ensure_terminal_focus_handle(ws_id, &term.agent_name, cx);
                fh.focus(window, cx);
                cx.notify();
            }
            Err(e) => self.set_notice(true, format!("启动 CLI 终端失败: {e:#}"), cx),
        }
    }

    /// 一键切换当前工作区的单屏 / 双屏终端布局（不强制关闭或重建已有会话）
    pub fn toggle_dual_terminal_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        if self.terminal_layout == TerminalLayout::Dual {
            self.terminal_layout = TerminalLayout::Single;
            cx.notify();
            return;
        }
        let terms = self.hub.workspace_terminals(ws_id);
        let live: Vec<_> = terms.iter().filter(|t| t.is_alive()).collect();
        if live.len() < 2 {
            self.set_notice(
                true,
                "当前工作区不足 2 个活跃终端，请先在右上角新建一个终端后再分屏",
                cx,
            );
            return;
        }
        let cfg = self.hub.workspace_flow_config(ws_id);
        let first = self
            .active_terminal
            .as_deref()
            .and_then(|n| live.iter().find(|t| t.agent_name == n))
            .map(|t| t.agent_name.clone())
            .unwrap_or_else(|| live[0].agent_name.clone());
        let second = cfg
            .role_bindings
            .reviewer
            .as_deref()
            .filter(|r| *r != first.as_str() && live.iter().any(|t| t.agent_name == *r))
            .or_else(|| {
                cfg.role_bindings
                    .implementers
                    .iter()
                    .find(|i| *i != &first && live.iter().any(|t| t.agent_name == **i))
                    .map(String::as_str)
            })
            .or_else(|| {
                live.iter()
                    .find(|t| t.agent_name != first)
                    .map(|t| t.agent_name.as_str())
            })
            .unwrap_or(&first)
            .to_string();

        self.collab_pair_names = Some((first.clone(), second));
        self.terminal_layout = TerminalLayout::Dual;
        let fh = self.ensure_terminal_focus_handle(ws_id, &first, cx);
        fh.focus(window, cx);
        cx.notify();
    }

    pub fn close_terminal(
        &mut self,
        ws_id: WorkspaceId,
        agent_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hub.close_terminal(ws_id, &agent_name);
        self.terminal_focus_handles
            .remove(&(ws_id, agent_name.clone()));
        self.terminal_views.remove(&(ws_id, agent_name.clone()));
        if self
            .collab_pair_names
            .as_ref()
            .is_some_and(|(a, b)| a == &agent_name || b == &agent_name)
        {
            self.collab_pair_names = None;
        }
        if self.review_target.as_deref() == Some(agent_name.as_str()) {
            self.review_target = None;
        }
        let remaining = self.hub.workspace_terminals(ws_id);
        let live_cnt = remaining.iter().filter(|t| t.is_alive()).count();
        if live_cnt < 2 {
            self.terminal_layout = TerminalLayout::Single;
        }
        if self.active_terminal.as_deref() == Some(agent_name.as_str()) {
            let next_active = remaining.first().map(|t| t.agent_name.clone());
            self.activate_workspace_terminal(ws_id, next_active.clone());
            if let Some(next_name) = next_active {
                let fh = self.ensure_terminal_focus_handle(ws_id, &next_name, cx);
                fh.focus(window, cx);
            }
        }
        cx.notify();
    }

    pub fn close_all_modals(&mut self) {
        if should_discard_draft_dir(
            self.discovery_draft_has_text,
            self.board_discovery_attachments.is_empty(),
        ) {
            self.discard_uncommitted_discovery_draft_dir();
        }
        if should_discard_draft_dir(
            self.amend_draft_has_text,
            self.amend_modal_attachments.is_empty(),
        ) {
            self.discard_uncommitted_amend_draft_dir();
        }
        self.show_add_project = false;
        self.show_new_workspace = false;
        self.pending_specs_modal_project_id = None;
        self.show_new_req_modal = false;
        self.promoting_discovery_id = None;
        self.force_delete_ws_confirm = None;
        self.show_amend_modal = false;
        self.attachment_image_preview = None;
        self.show_external_drift_diff_modal = false;
        self.show_full_regenerate_confirm_modal = false;
        self.board_design_regen_menu_open = false;
        self.board_tasks_group_dropdown_open = false;
        self.stage_action_menu_open = false;
        self.show_deliver_modal = false;
        self.deliver_modal_checks_expanded = false;
        self.show_archive_modal = false;
        self.show_baseline_restore_confirm = false;
        self.baseline_restore_preview = None;
        self.show_project_spec_settings = false;
        self.pending_delete_fs_target = None;
        self.confirming_delete_discovery_id = None;
        self.confirming_clear_discovery_history = false;
        self.confirming_manual_complete_task = None;
        self.mermaid_lightbox = None;
        self.rename_target = None;
        self.show_cli_settings = false;
        self.show_cli_edit_modal = false;
        self.pending_uninstall_cli = None;
        self.show_lsp_settings = false;
        self.pending_uninstall_lsp = None;
        self.show_sessions_modal = false;
        self.pending_delete_session = None;
        self.pending_rail_delete_sessions.clear();
        self.show_usage_modal = false;
        self.show_git_ops_modal = false;
        self.git_ops_pending_delete = None;
        self.show_updater_modal = false;
        self.show_about_modal = false;
        self.show_unsaved_exit_modal = false;
        self.lsp_toolbar_menu_open = false;
        self.symbol_search = None;
        self.breadcrumbs.open_dropdown_idx = None;
    }

    pub fn open_mermaid_lightbox(&mut self, source: String, cx: &mut Context<Self>) {
        self.mermaid_lightbox = Some(crate::mermaid_plugin::MermaidLightboxState::new(source));
        cx.notify();
    }

    pub fn close_mermaid_lightbox(&mut self, cx: &mut Context<Self>) {
        self.mermaid_lightbox = None;
        cx.notify();
    }

    pub fn update_mermaid_lightbox(
        &mut self,
        f: impl FnOnce(&mut crate::mermaid_plugin::MermaidLightboxState),
        cx: &mut Context<Self>,
    ) {
        if let Some(ref mut state) = self.mermaid_lightbox {
            f(state);
            cx.notify();
        }
    }

    pub fn open_cli_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_all_modals();
        self.show_cli_settings = true;
        self.reset_cli_form(window, cx);
        self.check_cli_updates_async(false, cx);
        self.refresh_openspec_cli_status(false, cx);
        cx.notify();
    }

    pub fn open_lsp_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_all_modals();
        self.show_lsp_settings = true;
        self.refresh_java_lsp_status(cx);
        self.sync_multi_lsp_inputs_from_config(window, cx);
        self.refresh_multi_lsp_probes(cx);
        cx.notify();
    }

    pub(crate) fn sync_multi_lsp_inputs_from_config(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let java_cmd = self
            .multi_lsp_config
            .java
            .custom_command
            .clone()
            .unwrap_or_default();
        self.lsp_java_custom_cmd_input
            .update(cx, |i, cx| i.set_value(&java_cmd, window, cx));
        let lombok = self
            .multi_lsp_config
            .java
            .lombok_jar_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        self.lsp_lombok_jar_input
            .update(cx, |i, cx| i.set_value(&lombok, window, cx));
        for &lang in LspLangId::all() {
            let markers = self.multi_lsp_config.root_markers_for(lang).join(", ");
            if let Some(ent) = self.lsp_root_markers_inputs.get(&lang) {
                ent.update(cx, |i, cx| i.set_value(&markers, window, cx));
            }
            if lang == LspLangId::Java {
                continue;
            }
            let cmd = self
                .multi_lsp_config
                .lang_config(lang)
                .and_then(|c| c.command.clone())
                .unwrap_or_default();
            let args = self
                .multi_lsp_config
                .lang_config(lang)
                .map(|c| c.args.join(" "))
                .unwrap_or_default();
            if let Some(ent) = self.lsp_custom_cmd_inputs.get(&lang) {
                ent.update(cx, |i, cx| i.set_value(&cmd, window, cx));
            }
            if let Some(ent) = self.lsp_custom_args_inputs.get(&lang) {
                ent.update(cx, |i, cx| i.set_value(&args, window, cx));
            }
        }
    }

    pub fn open_project_spec_settings(
        &mut self,
        project_id: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let proj = self.projects().into_iter().find(|p| p.id == project_id);
        let Some(proj) = proj else {
            return;
        };
        self.close_all_modals();
        self.spec_settings_project_id = Some(project_id);
        self.spec_settings_hub_repo_name = proj.spec_hub.as_ref().and_then(|h| h.repo_name.clone());
        self.spec_settings_hub_mode = proj
            .spec_hub
            .as_ref()
            .map(|h| h.mode)
            .unwrap_or(SpecHubMode::BranchPr);
        let hub_path_str = proj
            .spec_hub
            .as_ref()
            .map(|h| h.path.display().to_string())
            .unwrap_or_default();
        self.spec_settings_hub_path_input
            .update(cx, |i, cx| i.set_value(&hub_path_str, window, cx));
        self.spec_settings_hub_branch_tpl_input
            .update(cx, |i, cx| i.set_value(&proj.branch_naming.spec_hub_template, window, cx));
        self.spec_settings_code_branch_tpl_input
            .update(cx, |i, cx| i.set_value(&proj.branch_naming.code_repo_template, window, cx));
        let commit_str = proj.commit_template.clone().unwrap_or_default();
        self.spec_settings_commit_tpl_input
            .update(cx, |i, cx| i.set_value(&commit_str, window, cx));
        self.show_project_spec_settings = true;
        cx.notify();
    }

    pub fn save_project_spec_settings(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.spec_settings_project_id else {
            return;
        };
        let hub_raw = self
            .spec_settings_hub_path_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let spec_hub = if hub_raw.is_empty() {
            None
        } else {
            let hub_path = normalize_user_path(&hub_raw);
            let repo_name = self.projects().into_iter().find(|p| p.id == pid).and_then(|p| {
                p.discovered_repos
                    .iter()
                    .find(|r| r.abs_path == hub_path || Some(r.name.as_str()) == self.spec_settings_hub_repo_name.as_deref() && r.abs_path == hub_path)
                    .map(|r| r.name.clone())
            });
            let hub_is_git = repo_name.is_some() || hub_path.join(".git").exists();
            let mode = if hub_is_git {
                self.spec_settings_hub_mode
            } else {
                SpecHubMode::MainDirect
            };
            Some(SpecHubConfig {
                path: hub_path,
                repo_name,
                mode,
            })
        };
        let mut hub_tpl = self
            .spec_settings_hub_branch_tpl_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if hub_tpl.is_empty() {
            hub_tpl = "{slug}".to_string();
        }
        let mut code_tpl = self
            .spec_settings_code_branch_tpl_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if code_tpl.is_empty() {
            code_tpl = "{slug}".to_string();
        }
        let existing_overrides = self
            .projects()
            .into_iter()
            .find(|p| p.id == pid)
            .map(|p| p.branch_naming.repo_overrides)
            .unwrap_or_default();
        let branch_naming = BranchNamingConfig {
            spec_hub_template: hub_tpl,
            code_repo_template: code_tpl,
            repo_overrides: existing_overrides,
        };
        let commit_raw = self
            .spec_settings_commit_tpl_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let commit_template = (!commit_raw.is_empty()).then_some(commit_raw);

        let res = self
            .store
            .lock()
            .map_err(|e| anyhow::anyhow!("Store 锁异常: {e}"))
            .and_then(|mut s| s.update_project_spec_settings(pid, spec_hub, branch_naming, commit_template));
        match res {
            Ok(()) => {
                self.show_project_spec_settings = false;
                self.refresh_rail_spec_overview(cx);
                self.refresh_openspec_snapshot(cx);
                self.set_notice(false, "已保存项目协同与规范配置", cx);
            }
            Err(e) => self.set_notice(true, format!("保存项目配置失败: {e:#}"), cx),
        }
        cx.notify();
    }

    pub fn init_openspec_at_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        let target = normalize_user_path(&path.display().to_string());
        if !target.exists()
            && let Err(e) = fs::create_dir_all(&target)
        {
            self.set_notice(true, format!("创建目录失败 {}: {e}", target.display()), cx);
            return;
        }
        match init_openspec_repo(&target) {
            Ok(_) => {
                self.refresh_rail_spec_overview(cx);
                self.refresh_openspec_snapshot(cx);
                self.set_notice(
                    false,
                    format!("已初始化 OpenSpec 目录: {}/openspec/changes", target.display()),
                    cx,
                );
            }
            Err(e) => self.set_notice(true, format!("初始化 OpenSpec 失败: {e:#}"), cx),
        }
        cx.notify();
    }

    pub fn refresh_openspec_cli_status(&mut self, check_remote: bool, cx: &mut Context<Self>) {
        if self.openspec_cli_checking {
            return;
        }
        self.openspec_cli_checking = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let status = cx
                .background_executor()
                .spawn(async move { probe_openspec_cli_status(check_remote) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.openspec_cli_checking = false;
                app.openspec_cli_status = Some(status);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn save_openspec_cli_config_from_ui(&mut self, cx: &mut Context<Self>) {
        let non_empty = |v: String| {
            let t = v.trim().to_string();
            (!t.is_empty()).then_some(t)
        };
        let cfg = OpenSpecCliConfig {
            install_cmd: non_empty(self.openspec_install_cmd_input.read(cx).value().to_string()),
            upgrade_cmd: non_empty(self.openspec_upgrade_cmd_input.read(cx).value().to_string()),
            uninstall_cmd: non_empty(self.openspec_uninstall_cmd_input.read(cx).value().to_string()),
            npm_registry: non_empty(self.openspec_registry_input.read(cx).value().to_string()),
        };
        if let Err(e) = save_openspec_cli_config(&arbiter_home(), &cfg) {
            self.set_notice(true, format!("保存 OpenSpec CLI 配置失败: {e:#}"), cx);
            return;
        }
        self.openspec_cli_config = cfg;
        self.set_notice(false, "已保存 OpenSpec CLI 命令配置", cx);
        cx.notify();
    }

    pub fn run_openspec_cli_action(&mut self, action: &'static str, cx: &mut Context<Self>) {
        if self.cli_task_busy.is_some() {
            self.set_notice(true, "已有安装或升级任务正在执行，请稍候", cx);
            return;
        }
        self.save_openspec_cli_config_from_ui(cx);
        let status = self
            .openspec_cli_status
            .clone()
            .unwrap_or_else(|| probe_openspec_cli_status(false));
        let cfg = self.openspec_cli_config.clone();
        let cmd_res = match action {
            "install" => resolve_openspec_install_cmd(&cfg, &status),
            "upgrade" => resolve_openspec_upgrade_cmd(&cfg, &status),
            "uninstall" => resolve_openspec_uninstall_cmd(&cfg, &status),
            _ => return,
        };
        let cmd_str = match cmd_res {
            Ok(c) => c,
            Err(e) => {
                self.cli_task_log = Some((true, "OpenSpec CLI 前置检查未通过".to_string(), format!("{e:#}")));
                self.set_notice(true, format!("{e:#}"), cx);
                cx.notify();
                return;
            }
        };
        let action_label = match action {
            "install" => "安装",
            "upgrade" => "升级",
            _ => "卸载",
        };
        self.cli_task_busy = Some((
            "openspec".to_string(),
            format!("正在{action_label} OpenSpec CLI..."),
        ));
        self.cli_task_log = None;
        self.cli_last_failed_cmd = None;
        cx.notify();

        let home = arbiter_home();
        let mut all_bins: Vec<String> = self
            .plugin_host
            .providers()
            .into_iter()
            .map(|p| p.bin)
            .collect();
        all_bins.push("openspec".to_string());
        let cmd_for_err = cmd_str.clone();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let out = run_provider_shell_task(&cmd_str, &home, &all_bins)?;
                    let fresh_status = probe_openspec_cli_status(false);
                    Ok::<_, anyhow::Error>((out, fresh_status))
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.cli_task_busy = None;
                match res {
                    Ok((out, fresh_status)) => {
                        app.openspec_cli_status = Some(fresh_status);
                        app.cli_last_failed_cmd = None;
                        app.cli_task_log = Some((
                            false,
                            format!("OpenSpec CLI {action_label}成功"),
                            if out.trim().is_empty() {
                                "命令执行完成".to_string()
                            } else {
                                out
                            },
                        ));
                        app.refresh_openspec_snapshot(cx);
                        app.refresh_rail_spec_overview(cx);
                        app.set_notice(false, format!("OpenSpec CLI {action_label}完成"), cx);
                    }
                    Err(e) => {
                        let msg = format!("{e:#}");
                        app.cli_last_failed_cmd = Some(("OpenSpec CLI".to_string(), cmd_for_err));
                        app.cli_task_log = Some((
                            true,
                            format!("OpenSpec CLI {action_label}失败（可展开点「在终端运行」）"),
                            msg,
                        ));
                        app.set_notice(true, format!("OpenSpec CLI {action_label}失败"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn refresh_java_lsp_status(&mut self, cx: &mut Context<Self>) {
        if self.java_lsp_checking {
            return;
        }
        self.java_lsp_checking = true;
        let home = arbiter_home();
        let cfg = self.java_lsp_config.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let status = cx
                .background_executor()
                .spawn(async move { probe_java_lsp_env(&home, &cfg) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.java_lsp_checking = false;
                app.java_lsp_status = Some(status);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn select_java_home_override(
        &mut self,
        path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let mut cfg = self.java_lsp_config.clone();
        if let Some(raw) = path {
            match validate_jdk_home(&raw) {
                Ok(jdk) => {
                    if !jdk.jdtls_compatible {
                        self.set_notice(
                            true,
                            format!(
                                "运行 jdtls 需要 JDK 21+，Java {} ({}) 不可作为服务端运行 JDK（请添加至下方「项目运行时 JDK 池」）",
                                jdk.major,
                                jdk.home.display()
                            ),
                            cx,
                        );
                        return;
                    }
                    self.set_notice(
                        false,
                        format!(
                            "已切换 jdtls 运行 JDK: Java {} ({})",
                            jdk.major,
                            jdk.home.display()
                        ),
                        cx,
                    );
                    cfg.selected_java_home = Some(jdk.home);
                }
                Err(e) => {
                    self.set_notice(true, format!("{e:#}"), cx);
                    return;
                }
            }
        } else {
            cfg.selected_java_home = None;
            self.set_notice(false, "已恢复自动选择本地兼容 JDK (21+)", cx);
        }
        if let Err(e) = save_java_lsp_config(&arbiter_home(), &cfg) {
            self.set_notice(true, format!("保存 Java LSP 配置失败: {e:#}"), cx);
            return;
        }
        self.java_lsp_config = cfg;
        self.multi_lsp_config.java.java_home = self.java_lsp_config.selected_java_home.clone();
        if let Err(e) = save_multi_lsp_config(&arbiter_home(), &self.multi_lsp_config) {
            self.set_notice(true, format!("保存多语言 LSP 配置失败: {e:#}"), cx);
            return;
        }
        self.lsp.update_config(self.multi_lsp_config.clone());
        self.java_lsp_checking = false;
        self.refresh_java_lsp_status(cx);
        self.refresh_multi_lsp_probes(cx);
        self.restart_active_java_lsp_async(cx);
    }

    pub fn restart_active_java_lsp_async(&mut self, cx: &mut Context<Self>) {
        let lsp = self.lsp.clone();
        cx.spawn(async move |this, cx| {
            let _stopped = cx
                .background_executor()
                .spawn(async move { lsp.stop_lang_async(LspLangId::Java).await })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.lsp_synced_doc_versions
                    .retain(|p, _| LspLangId::from_path(p) != Some(LspLangId::Java));
                app.lsp_doc_versions
                    .retain(|p, _| LspLangId::from_path(p) != Some(LspLangId::Java));
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_and_save_java_multi_lsp_config(
        &mut self,
        cfg: MultiLspConfig,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Err(e) = save_multi_lsp_config(&arbiter_home(), &cfg) {
            self.set_notice(true, format!("保存多语言 LSP 配置失败: {e:#}"), cx);
            return false;
        }
        self.multi_lsp_config = cfg.clone();
        self.lsp.update_config(cfg);
        self.refresh_multi_lsp_probes(cx);
        self.restart_active_java_lsp_async(cx);
        true
    }

    pub fn toggle_java_auto_detect_runtimes(&mut self, cx: &mut Context<Self>) {
        let mut cfg = self.current_synced_multi_lsp_config();
        cfg.java.auto_detect_runtimes = !cfg.java.auto_detect_runtimes;
        let now_auto = cfg.java.auto_detect_runtimes;
        if !self.apply_and_save_java_multi_lsp_config(cfg, cx) {
            return;
        }
        self.set_notice(
            false,
            if now_auto {
                "已开启自动扫描本机 JDK 至项目运行时 JDK 池"
            } else {
                "已关闭自动扫描本机 JDK（仅使用手动配置的项目运行时 JDK）"
            },
            cx,
        );
        cx.notify();
    }

    pub fn add_java_project_runtime_from_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw = self
            .lsp_java_runtime_path_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if raw.is_empty() {
            self.set_notice(true, "请输入 JDK 目录路径", cx);
            return;
        }
        if self.try_add_java_project_runtime_path(normalize_user_path(&raw), cx) {
            self.lsp_java_runtime_path_input
                .update(cx, |i, cx| i.set_value("", window, cx));
        }
    }

    fn try_add_java_project_runtime_path(
        &mut self,
        raw_path: PathBuf,
        cx: &mut Context<Self>,
    ) -> bool {
        let jdk = match validate_jdk_home(&raw_path) {
            Ok(j) => j,
            Err(e) => {
                self.set_notice(true, format!("{e:#}"), cx);
                return false;
            }
        };
        let ee_name = java_ee_name_for_major(jdk.major);
        let mut cfg = self.current_synced_multi_lsp_config();
        let updated_existing = if let Some(existing) = cfg
            .java
            .runtimes
            .iter_mut()
            .find(|r| r.path == jdk.home || normalize_jdk_home(&r.path) == jdk.home || r.name == ee_name)
        {
            existing.name = ee_name.clone();
            existing.path = jdk.home.clone();
            true
        } else {
            cfg.java.runtimes.push(JavaRuntimeConfig {
                name: ee_name.clone(),
                path: jdk.home.clone(),
                default: false,
            });
            false
        };
        if !self.apply_and_save_java_multi_lsp_config(cfg, cx) {
            return false;
        }
        self.set_notice(
            false,
            if updated_existing {
                format!(
                    "已更新项目运行时 JDK: {} (Java {} · {})",
                    ee_name,
                    jdk.major,
                    jdk.home.display()
                )
            } else {
                format!(
                    "已添加项目运行时 JDK: {} (Java {} · {})",
                    ee_name,
                    jdk.major,
                    jdk.home.display()
                )
            },
            cx,
        );
        cx.notify();
        true
    }

    pub fn add_java_project_runtime_path(&mut self, raw_path: PathBuf, cx: &mut Context<Self>) {
        self.try_add_java_project_runtime_path(raw_path, cx);
    }

    pub fn pick_local_java_runtime_dir(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择项目运行时 JDK 目录 (JAVA_HOME 或 .jdk 目录)".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(chosen) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |app, cx| {
                app.add_java_project_runtime_path(chosen, cx);
            });
        })
        .detach();
    }

    pub fn set_java_project_runtime_default(&mut self, idx: usize, cx: &mut Context<Self>) {
        let mut cfg = self.current_synced_multi_lsp_config();
        if idx >= cfg.java.runtimes.len() {
            return;
        }
        for (i, rt) in cfg.java.runtimes.iter_mut().enumerate() {
            rt.default = i == idx;
        }
        let name = cfg.java.runtimes[idx].name.clone();
        if !self.apply_and_save_java_multi_lsp_config(cfg, cx) {
            return;
        }
        self.set_notice(false, format!("已将 {name} 设为默认项目运行时 JDK"), cx);
        cx.notify();
    }

    pub fn remove_java_project_runtime(&mut self, idx: usize, cx: &mut Context<Self>) {
        let mut cfg = self.current_synced_multi_lsp_config();
        if idx >= cfg.java.runtimes.len() {
            return;
        }
        let removed = cfg.java.runtimes.remove(idx);
        if !self.apply_and_save_java_multi_lsp_config(cfg, cx) {
            return;
        }
        self.set_notice(
            false,
            format!(
                "已移除项目运行时 JDK: {} ({})",
                removed.name,
                removed.path.display()
            ),
            cx,
        );
        cx.notify();
    }

    pub fn select_jdtls_bin_override(
        &mut self,
        path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let mut cfg = self.java_lsp_config.clone();
        if let Some(raw) = path {
            match validate_jdtls_bin(&raw) {
                Ok(bin) => {
                    self.set_notice(
                        false,
                        format!("已选择 jdtls 路径: {}", bin.display()),
                        cx,
                    );
                    cfg.selected_jdtls_bin = Some(bin);
                }
                Err(e) => {
                    self.set_notice(true, format!("{e:#}"), cx);
                    return;
                }
            }
        } else {
            cfg.selected_jdtls_bin = None;
            self.set_notice(false, "已恢复自动探测 jdtls 路径", cx);
        }
        if let Err(e) = save_java_lsp_config(&arbiter_home(), &cfg) {
            self.set_notice(true, format!("保存 jdtls 配置失败: {e:#}"), cx);
            return;
        }
        self.java_lsp_config = cfg;
        self.multi_lsp_config.java.jdtls_bin = self.java_lsp_config.selected_jdtls_bin.clone();
        let _ = save_multi_lsp_config(&arbiter_home(), &self.multi_lsp_config);
        self.lsp.update_config(self.multi_lsp_config.clone());
        self.java_lsp_checking = false;
        self.refresh_java_lsp_status(cx);
        self.refresh_multi_lsp_probes(cx);
    }

    pub fn pick_local_jdk_dir(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择本地 JDK 安装根目录 (JAVA_HOME 或 .jdk 目录)".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(chosen) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |app, cx| {
                app.select_java_home_override(Some(chosen), cx);
            });
        })
        .detach();
    }

    pub fn pick_local_jdtls_path(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some("选择本地 jdtls 安装目录或 bin/jdtls 可执行文件".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(chosen) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |app, cx| {
                app.select_jdtls_bin_override(Some(chosen), cx);
            });
        })
        .detach();
    }

    fn current_synced_multi_lsp_config(&self) -> MultiLspConfig {
        let mut cfg = self.multi_lsp_config.clone();
        cfg.java.java_home = self.java_lsp_config.selected_java_home.clone();
        cfg.java.jdtls_bin = self.java_lsp_config.selected_jdtls_bin.clone();
        cfg
    }

    fn lsp_shell_probe_bins(&self) -> Vec<String> {
        let mut bins: Vec<String> = self
            .plugin_host
            .providers()
            .into_iter()
            .map(|p| p.bin)
            .collect();
        for extra in [
            "jdtls",
            "java",
            "go",
            "gopls",
            "clangd",
            "node",
            "npm",
            "vtsls",
            "typescript-language-server",
            "vue-language-server",
            "intelephense",
            "phpactor",
            "python3",
            "pip3",
            "basedpyright-langserver",
            "pyright-langserver",
            "cargo",
            "rustup",
            "rust-analyzer",
            "curl",
            "unzip",
            "tar",
            "brew",
        ] {
            if !bins.iter().any(|b| b == extra) {
                bins.push(extra.to_string());
            }
        }
        bins
    }

    fn build_lsp_shell_exec_cmd(exec_cmd: &str, home: &Path) -> String {
        #[cfg(not(target_os = "windows"))]
        {
            let dirs: Vec<String> = lsp_managed_bin_dirs(home)
                .into_iter()
                .filter(|d| !d.as_os_str().is_empty())
                .map(|d| format!("'{}'", d.to_string_lossy().replace('\'', "'\\''")))
                .collect();
            if !dirs.is_empty() {
                return format!("PATH={}:\"$PATH\"; export PATH\n{exec_cmd}", dirs.join(":"));
            }
        }
        let _ = home;
        exec_cmd.to_string()
    }

    fn ensure_probe_for_lang(
        &mut self,
        lang_id: LspLangId,
        home: &Path,
    ) -> Option<LanguageProbeStatus> {
        if lang_id == LspLangId::Java && self.java_lsp_status.is_none() {
            self.java_lsp_status = Some(probe_java_lsp_env(home, &self.java_lsp_config));
        }
        if let Some(existing) = self
            .lsp_probe_statuses
            .iter()
            .find(|p| p.lang_id == lang_id)
            .cloned()
        {
            return Some(existing);
        }
        let cfg = self.current_synced_multi_lsp_config();
        let all = probe_all_lsp_languages(home, &cfg);
        let found = all.iter().find(|p| p.lang_id == lang_id).cloned();
        self.lsp_probe_statuses = all;
        found
    }

    /// 统计头部 LSP 按钮徽章所需的活跃会话数（非 Idle 且非 Error）与是否存在 Error 会话
    pub fn lsp_header_badge_summary(&self) -> (usize, bool) {
        let mut active_count = 0usize;
        let mut has_error = false;
        for snap in self.lsp.all_statuses() {
            match snap.phase {
                LspPhase::Idle => {}
                LspPhase::Error { .. } => has_error = true,
                LspPhase::Starting | LspPhase::Indexing { .. } | LspPhase::Ready => {
                    active_count += 1;
                }
            }
        }
        (active_count, has_error)
    }

    /// 发起单语言 LSP 安全卸载（含 Java jdtls），前置检查通过后写入统一二次确认状态
    pub fn request_lsp_uninstall(&mut self, lang_id: LspLangId, cx: &mut Context<Self>) {
        if self.lsp_task_busy.is_some() {
            self.set_notice(true, "已有 LSP 安装、升级或卸载任务正在执行，请稍候", cx);
            return;
        }
        let home = arbiter_home();
        let (probe, java_status_opt) = if lang_id == LspLangId::Java {
            let js = probe_java_lsp_env(&home, &self.java_lsp_config);
            self.java_lsp_status = Some(js.clone());
            let jdtls_path = js.effective_jdtls.as_ref().map(|d| d.bin_path.clone());
            let (install_source, can_uninstall) = detect_install_source_for_path(
                &home,
                LspLangId::Java,
                jdtls_path.as_deref(),
                Some(&js),
            );
            let jdtls_probe = LanguageProbeStatus {
                lang_id: LspLangId::Java,
                display_name: "Eclipse jdtls (Java)".to_string(),
                enabled: self.multi_lsp_config.java.enabled,
                installed: jdtls_path.is_some(),
                resolved_command: jdtls_path,
                effective_args: Vec::new(),
                backend_label: "Eclipse jdtls".to_string(),
                detail: String::new(),
                lombok_jar: None,
                install_source,
                can_uninstall,
                version: js.effective_jdtls.as_ref().and_then(|d| d.version.clone()),
                managed_dir: lsp_managed_dir_for_lang(&home, LspLangId::Java),
                install_hint: String::new(),
            };
            (jdtls_probe, Some(js))
        } else {
            let Some(p) = self.ensure_probe_for_lang(lang_id, &home) else {
                return;
            };
            (p, self.java_lsp_status.clone())
        };
        let plan = plan_lsp_install_action(
            &home,
            lang_id,
            LspInstallAction::Uninstall,
            &probe,
            java_status_opt.as_ref(),
        );
        let unsafe_source = !probe.installed
            || !probe.can_uninstall
            || matches!(
                probe.install_source,
                LspInstallSource::SystemExternal | LspInstallSource::NotInstalled
            );
        let Some(exec_cmd) = plan.shell_command.filter(|_| !unsafe_source) else {
            let reason = plan
                .manual_guide
                .or(plan.missing_prereq)
                .unwrap_or_else(|| {
                    "当前路径为系统外部已有或手工配置路径，Arbiter 不会自动删除".to_string()
                });
            self.lsp_task_log = Some((
                true,
                format!("无法安全卸载 {} LSP", lang_id.display_name()),
                reason,
            ));
            self.set_notice(
                true,
                format!("无法安全卸载 {} LSP", lang_id.display_name()),
                cx,
            );
            cx.notify();
            return;
        };

        self.pending_uninstall_lsp = Some(PendingLspUninstall {
            lang_id,
            display_name: probe.display_name,
            source_label: plan.source_label,
            target_path: plan.target_path.display().to_string(),
            command_preview: plan.command_preview,
            exec_cmd,
        });
        cx.notify();
    }

    pub fn cancel_lsp_uninstall(&mut self, cx: &mut Context<Self>) {
        self.pending_uninstall_lsp = None;
        cx.notify();
    }

    pub fn confirm_lsp_uninstall(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_uninstall_lsp.take() else {
            return;
        };
        if self.lsp_task_busy.is_some() {
            self.set_notice(true, "已有 LSP 安装、升级或卸载任务正在执行，请稍候", cx);
            cx.notify();
            return;
        }
        self.execute_lsp_plan_task(
            pending.lang_id,
            LspInstallAction::Uninstall,
            pending.display_name,
            pending.exec_cmd,
            pending.command_preview,
            cx,
        );
    }

    /// 统一调度全 8 语言 LSP 安装 / 升级 / 卸载（卸载强制经 request_lsp_uninstall 二次确认）
    pub fn run_lsp_install_action(
        &mut self,
        lang_id: LspLangId,
        action: LspInstallAction,
        cx: &mut Context<Self>,
    ) {
        if action == LspInstallAction::Uninstall {
            self.request_lsp_uninstall(lang_id, cx);
            return;
        }
        if self.lsp_task_busy.is_some() {
            self.set_notice(true, "已有 LSP 安装、升级或卸载任务正在执行，请稍候", cx);
            return;
        }
        let home = arbiter_home();
        let Some(probe) = self.ensure_probe_for_lang(lang_id, &home) else {
            return;
        };
        let plan = plan_lsp_install_action(
            &home,
            lang_id,
            action,
            &probe,
            self.java_lsp_status.as_ref(),
        );
        let Some(exec_cmd) = plan.shell_command else {
            let mut detail_parts = Vec::new();
            if let Some(prereq) = plan.missing_prereq.as_deref().filter(|s| !s.trim().is_empty()) {
                detail_parts.push(format!("缺失前置依赖：{prereq}"));
            }
            if let Some(guide) = plan.manual_guide.as_deref().filter(|s| !s.trim().is_empty()) {
                detail_parts.push(guide.to_string());
            }
            if !plan.command_preview.trim().is_empty() {
                detail_parts.push(format!("手动执行命令：\n{}", plan.command_preview));
                self.lsp_last_failed_cmd =
                    Some((plan.target_label.clone(), plan.command_preview.clone()));
            } else {
                self.lsp_last_failed_cmd = None;
            }
            let action_label = match action {
                LspInstallAction::Install => "安装",
                LspInstallAction::Upgrade => "升级",
                LspInstallAction::Uninstall => "卸载",
            };
            let title = format!("{} {action_label}前置检查未通过", plan.target_label);
            let detail = if detail_parts.is_empty() {
                "当前环境不支持一键执行，请按指引手动处理".to_string()
            } else {
                detail_parts.join("\n\n")
            };
            self.lsp_task_log = Some((true, title.clone(), detail));
            self.set_notice(true, title, cx);
            cx.notify();
            return;
        };

        self.execute_lsp_plan_task(
            lang_id,
            action,
            plan.target_label,
            exec_cmd,
            plan.command_preview,
            cx,
        );
    }

    fn execute_lsp_plan_task(
        &mut self,
        lang_id: LspLangId,
        action: LspInstallAction,
        target_label: String,
        exec_cmd: String,
        command_preview: String,
        cx: &mut Context<Self>,
    ) {
        let action_label = match action {
            LspInstallAction::Install => "安装",
            LspInstallAction::Upgrade => "升级",
            LspInstallAction::Uninstall => "卸载",
        };
        self.lsp_task_busy = Some((
            format!("{}-{}", lang_id.id_str(), action_label),
            format!("正在{action_label} {target_label}..."),
        ));
        self.lsp_task_log = None;
        self.lsp_last_failed_cmd = None;
        cx.notify();

        let home = arbiter_home();
        let lsp = self.lsp.clone();
        let mut next_java_cfg = self.java_lsp_config.clone();
        let mut next_multi_cfg = self.current_synced_multi_lsp_config();
        let all_bins = self.lsp_shell_probe_bins();
        let cmd_for_exec = Self::build_lsp_shell_exec_cmd(&exec_cmd, &home);
        let cmd_for_fallback = if command_preview.trim().is_empty() {
            exec_cmd
        } else {
            command_preview
        };

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    // 升级或卸载前先串行停机释放文件句柄，防止并发写删竞争
                    if matches!(action, LspInstallAction::Upgrade | LspInstallAction::Uninstall) {
                        lsp.stop_lang_async(lang_id).await;
                    }
                    let out = run_provider_shell_task(&cmd_for_exec, &home, &all_bins)?;

                    if action == LspInstallAction::Uninstall {
                        if lang_id == LspLangId::Java {
                            if next_java_cfg
                                .selected_jdtls_bin
                                .as_ref()
                                .is_some_and(|p| !p.exists())
                            {
                                next_java_cfg.selected_jdtls_bin = None;
                                next_multi_cfg.java.jdtls_bin = None;
                                let _ = save_java_lsp_config(&home, &next_java_cfg);
                            }
                            if let Some(cmd) = next_multi_cfg.java.custom_command.as_deref() {
                                let p = Path::new(cmd.trim());
                                if (p.is_absolute() || cmd.contains('/') || cmd.contains('\\'))
                                    && !p.exists()
                                {
                                    next_multi_cfg.java.custom_command = None;
                                }
                            }
                        } else if let Some(lang_cfg) = next_multi_cfg.lang_config_mut(lang_id)
                            && let Some(cmd) = lang_cfg.command.as_deref()
                        {
                            let p = Path::new(cmd.trim());
                            if (p.is_absolute() || cmd.contains('/') || cmd.contains('\\'))
                                && !p.exists()
                            {
                                lang_cfg.command = None;
                            }
                        }
                        let _ = save_multi_lsp_config(&home, &next_multi_cfg);
                    } else if lang_id == LspLangId::Java {
                        let mut java_cfg_changed = false;
                        if next_java_cfg
                            .selected_jdtls_bin
                            .as_ref()
                            .is_some_and(|p| !p.exists())
                        {
                            next_java_cfg.selected_jdtls_bin = None;
                            java_cfg_changed = true;
                        }
                        if next_java_cfg
                            .selected_java_home
                            .as_ref()
                            .is_some_and(|p| !p.exists())
                        {
                            next_java_cfg.selected_java_home = None;
                            java_cfg_changed = true;
                        }
                        if java_cfg_changed {
                            let _ = save_java_lsp_config(&home, &next_java_cfg);
                        }
                        next_multi_cfg.java.java_home = next_java_cfg.selected_java_home.clone();
                        next_multi_cfg.java.jdtls_bin = next_java_cfg.selected_jdtls_bin.clone();
                        let _ = save_multi_lsp_config(&home, &next_multi_cfg);
                    }

                    let fresh_java_status = if lang_id == LspLangId::Java {
                        Some(probe_java_lsp_env(&home, &next_java_cfg))
                    } else {
                        None
                    };
                    let fresh_probes = probe_all_lsp_languages(&home, &next_multi_cfg);
                    Ok::<_, anyhow::Error>((
                        out,
                        next_java_cfg,
                        next_multi_cfg,
                        fresh_java_status,
                        fresh_probes,
                    ))
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                app.lsp_task_busy = None;
                match res {
                    Ok((out, updated_java_cfg, updated_multi_cfg, fresh_java, fresh_probes)) => {
                        app.java_lsp_config = updated_java_cfg;
                        app.multi_lsp_config = updated_multi_cfg.clone();
                        if let Some(js) = fresh_java {
                            app.java_lsp_status = Some(js);
                        }
                        app.lsp_probe_statuses = fresh_probes;
                        app.lsp.update_config(updated_multi_cfg);
                        app.lsp_last_failed_cmd = None;
                        app.lsp_task_log = Some((
                            false,
                            format!("{target_label} {action_label}成功"),
                            if out.trim().is_empty() {
                                "执行完成".to_string()
                            } else {
                                out
                            },
                        ));
                        app.set_notice(false, format!("{target_label} {action_label}完成"), cx);
                    }
                    Err(e) => {
                        let msg = format!("{e:#}");
                        app.lsp_last_failed_cmd = Some((target_label.clone(), cmd_for_fallback));
                        app.lsp_task_log = Some((
                            true,
                            format!("{target_label} {action_label}失败（可点击「在终端运行」）"),
                            msg,
                        ));
                        app.set_notice(true, format!("{target_label} {action_label}失败"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 清空指定语言的自定义命令、参数与 Root Markers 覆盖并恢复自动探测
    pub fn reset_lsp_lang_to_auto_probe(
        &mut self,
        lang_id: LspLangId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut cfg = self.current_synced_multi_lsp_config();
        let default_cfg = MultiLspConfig::default();
        if lang_id == LspLangId::Java {
            cfg.java.custom_command = None;
            cfg.java.custom_args.clear();
            cfg.java.root_markers = default_cfg.java.root_markers.clone();
            if cfg.java.backend == JavaBackendKind::Custom {
                cfg.java.backend = JavaBackendKind::Jdtls;
            }
        } else if let Some(lang_cfg) = cfg.lang_config_mut(lang_id) {
            lang_cfg.command = None;
            lang_cfg.args.clear();
            lang_cfg.root_markers = default_cfg.root_markers_for(lang_id).to_vec();
        } else {
            return;
        }

        if let Err(e) = save_multi_lsp_config(&arbiter_home(), &cfg) {
            self.set_notice(true, format!("保存多语言 LSP 配置失败: {e:#}"), cx);
            return;
        }
        self.multi_lsp_config = cfg.clone();
        self.lsp.update_config(cfg);
        self.sync_multi_lsp_inputs_from_config(window, cx);
        self.refresh_multi_lsp_probes(cx);
        if lang_id == LspLangId::Java {
            self.refresh_java_lsp_status(cx);
        }
        self.set_notice(
            false,
            format!("{} LSP 已恢复自动探测", lang_id.display_name()),
            cx,
        );
        cx.notify();
    }

    pub fn run_java_lsp_action(&mut self, action: &'static str, cx: &mut Context<Self>) {
        if self.lsp_task_busy.is_some() {
            self.set_notice(true, "已有 LSP 安装、升级或卸载任务正在执行，请稍候", cx);
            return;
        }
        let home = arbiter_home();
        let cfg = self.java_lsp_config.clone();
        let status = self
            .java_lsp_status
            .clone()
            .unwrap_or_else(|| probe_java_lsp_env(&home, &cfg));
        let (target_label, action_label, cmd_str) = match action {
            "install_jdtls" => ("jdtls", "安装", resolve_jdtls_install_cmd(&home)),
            "upgrade_jdtls" => ("jdtls", "升级", resolve_jdtls_upgrade_cmd(&home, &status)),
            "uninstall_jdtls" => {
                self.request_lsp_uninstall(LspLangId::Java, cx);
                return;
            }
            "install_jdk21" => ("JDK 21", "安装", resolve_jdk21_install_cmd(&home)),
            _ => return,
        };

        self.lsp_task_busy = Some((
            format!("java-{action}"),
            format!("正在{action_label} {target_label}..."),
        ));
        self.lsp_task_log = None;
        self.lsp_last_failed_cmd = None;
        cx.notify();

        let lsp = self.lsp.clone();
        let all_bins = self.lsp_shell_probe_bins();
        let cmd_for_err = cmd_str.clone();
        let cmd_for_exec = Self::build_lsp_shell_exec_cmd(&cmd_str, &home);
        let mut next_multi_cfg = self.current_synced_multi_lsp_config();

        cx.spawn(async move |this, cx| {
            let mut next_cfg = cfg.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    if matches!(action, "upgrade_jdtls" | "uninstall_jdtls") {
                        lsp.stop_lang_async(LspLangId::Java).await;
                    }
                    let out = run_provider_shell_task(&cmd_for_exec, &home, &all_bins)?;
                    if action == "uninstall_jdtls" {
                        if let Some(sel) = next_cfg.selected_jdtls_bin.as_ref()
                            && !sel.exists()
                        {
                            next_cfg.selected_jdtls_bin = None;
                            let _ = save_java_lsp_config(&home, &next_cfg);
                        }
                    } else if action == "install_jdk21" {
                        let managed_jdk = home.join("tools/jdk/temurin-21");
                        if let Ok(jdk) = validate_jdk_home(&managed_jdk)
                            && (!next_cfg.selected_java_home.as_ref().is_some_and(|p| p.exists())
                                || !probe_java_lsp_env(&home, &next_cfg).jdk_ready_for_jdtls)
                        {
                            next_cfg.selected_java_home = Some(jdk.home);
                            let _ = save_java_lsp_config(&home, &next_cfg);
                        }
                    }
                    next_multi_cfg.java.java_home = next_cfg.selected_java_home.clone();
                    next_multi_cfg.java.jdtls_bin = next_cfg.selected_jdtls_bin.clone();
                    let _ = save_multi_lsp_config(&home, &next_multi_cfg);
                    let fresh_status = probe_java_lsp_env(&home, &next_cfg);
                    let fresh_probes = probe_all_lsp_languages(&home, &next_multi_cfg);
                    Ok::<_, anyhow::Error>((out, next_cfg, next_multi_cfg, fresh_status, fresh_probes))
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.lsp_task_busy = None;
                match res {
                    Ok((out, updated_cfg, updated_multi_cfg, fresh_status, fresh_probes)) => {
                        app.java_lsp_config = updated_cfg;
                        app.multi_lsp_config = updated_multi_cfg.clone();
                        app.lsp.update_config(updated_multi_cfg);
                        app.java_lsp_status = Some(fresh_status);
                        app.lsp_probe_statuses = fresh_probes;
                        app.lsp_last_failed_cmd = None;
                        app.lsp_task_log = Some((
                            false,
                            format!("{target_label} {action_label}成功"),
                            if out.trim().is_empty() {
                                "执行完成".to_string()
                            } else {
                                out
                            },
                        ));
                        app.set_notice(false, format!("{target_label} {action_label}完成"), cx);
                    }
                    Err(e) => {
                        let msg = format!("{e:#}");
                        app.lsp_last_failed_cmd = Some((target_label.to_string(), cmd_for_err));
                        app.lsp_task_log = Some((
                            true,
                            format!("{target_label} {action_label}失败（可点击「在终端运行」）"),
                            msg,
                        ));
                        app.set_notice(true, format!("{target_label} {action_label}失败"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn refresh_rail_spec_overview(&mut self, cx: &mut Context<Self>) {
        self.refresh_rail_spec_overview_with_fetch(false, cx);
    }

    pub fn refresh_rail_spec_overview_with_fetch(
        &mut self,
        fetch_remote: bool,
        cx: &mut Context<Self>,
    ) {
        if self.rail_spec_scanning {
            return;
        }
        let projects = self.projects();
        let mut scan_jobs = Vec::with_capacity(projects.len());
        for proj in projects {
            let workspaces = self.workspaces_for_project(proj.id);
            let mut wt_jobs = Vec::new();
            let mut existing_slugs: HashSet<String> = HashSet::new();
            for ws in workspaces {
                let flow_cfg = self.hub.workspace_flow_config(ws.id);
                if let Some(spec) = ws.worktree_spec() {
                    if let Some(chg) = flow_cfg.active_change.as_deref() {
                        existing_slugs.insert(chg.to_string());
                    }
                    if let Some(s) = spec.change_slug.as_deref() {
                        existing_slugs.insert(s.to_string());
                    }
                    let has_bound_spec = flow_cfg.active_change.is_some()
                        || spec.change_slug.is_some()
                        || spec.mounted_repos.iter().any(|r| r.is_spec_hub);
                    if has_bound_spec {
                        existing_slugs.insert(ws.name.clone());
                    }
                    let slug = spec
                        .change_slug
                        .clone()
                        .or_else(|| flow_cfg.active_change.clone());
                    let mounted_tuple: Vec<(String, PathBuf, String, bool, Option<String>)> = spec
                        .mounted_repos
                        .iter()
                        .map(|r| {
                            (
                                r.repo_name.clone(),
                                r.worktree_path.clone(),
                                r.branch.clone(),
                                r.is_spec_hub,
                                r.spec_change_slug.clone(),
                            )
                        })
                        .collect();
                    let chg_id = spec.change_id.clone();
                    wt_jobs.push((ws.id, mounted_tuple, slug, chg_id));
                }
            }

            let mut spec_roots: Vec<(String, PathBuf)> = Vec::new();
            if let Some(hub) = &proj.spec_hub {
                let lbl = hub
                    .repo_name
                    .clone()
                    .or_else(|| {
                        hub.path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .map(str::to_string)
                    })
                    .unwrap_or_else(|| "需求总仓".to_string());
                spec_roots.push((lbl, hub.path.clone()));
            } else {
                spec_roots.push((proj.name.clone(), proj.root_path.clone()));
                for r in &proj.discovered_repos {
                    if r.abs_path != proj.root_path {
                        spec_roots.push((r.name.clone(), r.abs_path.clone()));
                    }
                }
            }
            scan_jobs.push((proj.id, spec_roots, existing_slugs, wt_jobs));
        }

        self.rail_spec_scanning = true;
        cx.spawn(async move |this, cx| {
            let (pending_map, units_map) = cx
                .background_executor()
                .spawn(async move {
                    let mut p_map: HashMap<ProjectId, Vec<PendingHubChange>> = HashMap::new();
                    let mut u_map: HashMap<WorkspaceId, Vec<RepoSpecUnit>> = HashMap::new();
                    for (pid, spec_roots, existing_slugs, wt_jobs) in scan_jobs {
                        let pending = scan_pending_hub_changes_ex(
                            &spec_roots,
                            &existing_slugs,
                            fetch_remote,
                        );
                        if !pending.is_empty() {
                            p_map.insert(pid, pending);
                        }
                        for (ws_id, mounted, slug, chg_id) in wt_jobs {
                            let units = scan_worktree_spec_units_ex(
                                &mounted,
                                slug.as_deref(),
                                chg_id.as_deref(),
                            );
                            u_map.insert(ws_id, units);
                        }
                    }
                    (p_map, u_map)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.rail_spec_scanning = false;
                app.rail_pending_changes = pending_map;
                app.rail_worktree_spec_units = units_map;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn open_new_cli_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_cli_form(window, cx);
        self.show_cli_edit_modal = true;
        cx.notify();
    }

    pub fn reset_cli_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cli_editing_id = None;
        self.cli_bin_pending = None;
        self.cli_id_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.cli_name_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.cli_bin_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.cli_args_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.cli_req_env_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.cli_env_pairs_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.cli_install_cmd_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.cli_upgrade_cmd_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.cli_uninstall_cmd_input
            .update(cx, |i, cx| i.set_value("", window, cx));
    }

    pub fn edit_cli_provider(
        &mut self,
        p: &CliProvider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cli_editing_id = Some(p.id.clone());
        let id = p.id.clone();
        let name = p.name.clone();
        let bin = p.bin.clone();
        let args = p.default_args.join(" ");
        let req_env = p.required_env.join(", ");
        let env_pairs = p
            .env
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ");
        let install_cmd = p.install_cmd.clone().unwrap_or_default();
        let upgrade_cmd = p.upgrade_cmd.clone().unwrap_or_default();
        let uninstall_cmd = p.uninstall_cmd.clone().unwrap_or_default();
        self.cli_id_input
            .update(cx, |i, cx| i.set_value(id, window, cx));
        self.cli_name_input
            .update(cx, |i, cx| i.set_value(name, window, cx));
        self.cli_bin_input
            .update(cx, |i, cx| i.set_value(bin, window, cx));
        self.cli_args_input
            .update(cx, |i, cx| i.set_value(args, window, cx));
        self.cli_req_env_input
            .update(cx, |i, cx| i.set_value(req_env, window, cx));
        self.cli_env_pairs_input
            .update(cx, |i, cx| i.set_value(env_pairs, window, cx));
        self.cli_install_cmd_input
            .update(cx, |i, cx| i.set_value(install_cmd, window, cx));
        self.cli_upgrade_cmd_input
            .update(cx, |i, cx| i.set_value(upgrade_cmd, window, cx));
        self.cli_uninstall_cmd_input
            .update(cx, |i, cx| i.set_value(uninstall_cmd, window, cx));
        self.show_cli_edit_modal = true;
        cx.notify();
    }

    pub fn browse_cli_executable(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择 CLI 可执行文件".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(chosen) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |app, cx| {
                app.cli_bin_pending = Some(chosen.to_string_lossy().to_string());
                cx.notify();
            });
        })
        .detach();
    }

    pub fn save_cli_provider_from_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.cli_id_input.read(cx).value().trim().to_string();
        let name = self.cli_name_input.read(cx).value().trim().to_string();
        let bin = self.cli_bin_input.read(cx).value().trim().to_string();
        let args: Vec<String> = self
            .cli_args_input
            .read(cx)
            .value()
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let required_env: Vec<String> = self
            .cli_req_env_input
            .read(cx)
            .value()
            .split([',', '，'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let mut env = HashMap::new();
        for pair in self.cli_env_pairs_input.read(cx).value().split([';', '\n']) {
            if let Some((k, v)) = pair.split_once('=') {
                let key = k.trim();
                if !key.is_empty() {
                    env.insert(key.to_string(), v.trim().to_string());
                }
            }
        }

        let mut provider = self
            .plugin_host
            .find_provider(&id)
            .unwrap_or_else(|| CliProvider {
                id: id.clone(),
                name: name.clone(),
                bin: bin.clone(),
                enabled: true,
                description: String::new(),
                default_args: Vec::new(),
                extra_dir_args: Vec::new(),
                version_args: Vec::new(),
                install_cmd: None,
                upgrade_cmd: None,
                uninstall_cmd: None,
                homepage: None,
                env: HashMap::new(),
                required_env: Vec::new(),
                prompt_injection: PromptInjectionConfig::default(),
                session_config: None,
                resume: None,
                approval_patterns: Vec::new(),
                pre_launch_cmd: None,
            });
        let install_cmd_raw = self
            .cli_install_cmd_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let upgrade_cmd_raw = self
            .cli_upgrade_cmd_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let uninstall_cmd_raw = self
            .cli_uninstall_cmd_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        provider.id = id.clone();
        provider.name = if name.is_empty() { id.clone() } else { name };
        provider.bin = bin;
        provider.enabled = true;
        provider.default_args = args;
        provider.required_env = required_env;
        provider.env = env;
        provider.install_cmd = (!install_cmd_raw.is_empty()).then_some(install_cmd_raw);
        provider.upgrade_cmd = (!upgrade_cmd_raw.is_empty()).then_some(upgrade_cmd_raw);
        provider.uninstall_cmd = (!uninstall_cmd_raw.is_empty()).then_some(uninstall_cmd_raw);

        match self.plugin_host.upsert_provider(provider) {
            Ok(()) => {
                self.sync_selected_provider();
                if self
                    .plugin_host
                    .available_providers()
                    .iter()
                    .any(|p| p.id == id)
                {
                    self.selected_provider_id = id.clone();
                }
                self.reset_cli_form(window, cx);
                self.show_cli_edit_modal = false;
                self.check_cli_updates_async(false, cx);
                self.set_notice(false, format!("已保存 CLI 配置: {id}"), cx);
            }
            Err(e) => self.set_notice(true, format!("保存 CLI 配置失败: {e:#}"), cx),
        }
    }

    pub fn toggle_cli_provider_enabled(
        &mut self,
        id: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        match self.plugin_host.toggle_provider_enabled(&id, enabled) {
            Ok(()) => {
                self.sync_selected_provider();
                self.set_notice(
                    false,
                    format!("CLI {} 已{}", id, if enabled { "启用" } else { "禁用" }),
                    cx,
                );
            }
            Err(e) => self.set_notice(true, format!("更新 CLI 状态失败: {e:#}"), cx),
        }
    }

    pub fn delete_or_disable_cli_provider(&mut self, id: String, cx: &mut Context<Self>) {
        match self.plugin_host.delete_or_disable_provider(&id) {
            Ok(()) => {
                self.sync_selected_provider();
                self.set_notice(false, format!("已移除/禁用 CLI: {id}"), cx);
            }
            Err(e) => self.set_notice(true, format!("操作失败: {e:#}"), cx),
        }
    }

    pub fn refresh_cli_detection(&mut self, cx: &mut Context<Self>) {
        match self.plugin_host.reload_providers() {
            Ok(()) => {
                self.sync_selected_provider();
                self.check_cli_updates_async(true, cx);
                let count = self.plugin_host.available_providers().len();
                self.set_notice(
                    false,
                    format!("正在检查更新 · 当前共 {count} 个可用 CLI"),
                    cx,
                );
            }
            Err(e) => self.set_notice(true, format!("重检失败: {e:#}"), cx),
        }
    }

    /// 统计已安装、已启用、具备升级命令且远端检测到新版本的 Agent 数量
    pub fn updatable_cli_count(&self) -> usize {
        self.plugin_host
            .all_providers_status()
            .into_iter()
            .filter(|(p, path)| {
                p.enabled
                    && p.id != "shell"
                    && path.is_some()
                    && self
                        .cli_version_statuses
                        .get(&p.id)
                        .is_some_and(|s| s.update_available)
                    && resolve_effective_upgrade_cmd(p).is_some()
            })
            .count()
    }

    /// 异步探测所有已安装 CLI 本地版本并与远端最新稳定版比对（支持强制刷新远端）
    pub fn check_cli_updates_async(&mut self, force_remote: bool, cx: &mut Context<Self>) {
        if self.cli_checking_updates {
            return;
        }
        let ready: Vec<CliProvider> = self
            .plugin_host
            .all_providers_status()
            .into_iter()
            .filter(|(p, path)| p.enabled && p.id != "shell" && path.is_some())
            .map(|(p, _)| p)
            .collect();
        self.cli_checking_updates = true;
        cx.notify();
        let home = arbiter_home();

        cx.spawn(async move |this, cx| {
            let statuses = cx
                .background_executor()
                .spawn(async move { probe_and_check_cli_updates(&home, &ready, force_remote) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.cli_checking_updates = false;
                app.cli_versions = statuses
                    .iter()
                    .map(|(k, st)| (k.clone(), st.current_clean.clone()))
                    .collect();
                app.cli_version_statuses = statuses;
                cx.notify();
            });
        })
        .detach();
    }

    /// 兼容旧调用名称
    pub fn probe_all_cli_versions(&mut self, cx: &mut Context<Self>) {
        self.check_cli_updates_async(false, cx);
    }

    /// 请求卸载指定已安装 CLI（展示确认横条避免误删）
    pub fn request_cli_uninstall(&mut self, provider_id: String, cx: &mut Context<Self>) {
        if self.cli_task_busy.is_some() {
            self.set_notice(true, "已有 CLI 安装/升级/卸载任务正在执行，请稍候", cx);
            return;
        }
        let Some(provider) = self.plugin_host.find_provider(&provider_id) else {
            return;
        };
        let Some(cmd) = resolve_effective_uninstall_cmd(&provider) else {
            self.set_notice(
                true,
                format!("{} 未配置卸载命令，请点击编辑补充", provider.name),
                cx,
            );
            return;
        };
        self.pending_uninstall_cli = Some((provider.id, provider.name, cmd));
        cx.notify();
    }

    /// 确认并在后台执行 CLI 卸载命令
    pub fn confirm_cli_uninstall(&mut self, cx: &mut Context<Self>) {
        let Some((provider_id, pname, cmd_str)) = self.pending_uninstall_cli.take() else {
            return;
        };
        if self.cli_task_busy.is_some() {
            self.set_notice(true, "已有 CLI 任务正在执行，请稍候", cx);
            return;
        }
        self.cli_task_busy = Some((provider_id.clone(), format!("正在卸载 {pname}...")));
        self.cli_task_log = None;
        self.cli_last_failed_cmd = None;
        cx.notify();

        let home = arbiter_home();
        let all_bins: Vec<String> = self
            .plugin_host
            .providers()
            .into_iter()
            .map(|p| p.bin)
            .collect();
        let pname_err = pname.clone();
        let cmd_for_err = cmd_str.clone();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { run_provider_shell_task(&cmd_str, &home, &all_bins) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.cli_task_busy = None;
                let _ = app.plugin_host.reload_providers();
                app.sync_selected_provider();
                app.cli_versions.remove(&provider_id);
                app.cli_version_statuses.remove(&provider_id);
                match res {
                    Ok(out) => {
                        let still_found = app
                            .plugin_host
                            .providers()
                            .into_iter()
                            .find(|p| p.id == provider_id)
                            .and_then(|p| resolve_executable_in_env(&p.bin));
                        if let Some(rem_path) = still_found {
                            let warn_msg = format!(
                                "{out}\n\n[提示] 检测到另一处路径仍存在可执行文件：{}\n可能通过多种方式重复安装，可再次点击卸载按钮移除残留副本。",
                                rem_path.display()
                            );
                            app.cli_task_log =
                                Some((true, format!("{pname} 仍有残留副本"), warn_msg));
                            app.set_notice(
                                true,
                                format!("{pname} 在 {} 仍有残留可执行文件", rem_path.display()),
                                cx,
                            );
                        } else {
                            app.cli_last_failed_cmd = None;
                            app.cli_task_log = Some((false, format!("{pname} 已卸载"), out));
                            app.set_notice(false, format!("{pname} 卸载完成"), cx);
                        }
                    }
                    Err(e) => {
                        let msg = format!("{e:#}");
                        app.cli_last_failed_cmd = Some((pname_err, cmd_for_err));
                        app.cli_task_log = Some((
                            true,
                            format!("{pname} 卸载失败（若需交互确认可点「在终端运行」）"),
                            msg,
                        ));
                        app.set_notice(true, format!("{pname} 卸载失败"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 后台执行原生安装或升级命令
    pub fn run_cli_install_or_upgrade(
        &mut self,
        provider_id: String,
        is_upgrade: bool,
        cx: &mut Context<Self>,
    ) {
        if self.cli_task_busy.is_some() {
            self.set_notice(true, "已有安装或升级任务正在执行，请稍候", cx);
            return;
        }
        let Some(provider) = self.plugin_host.find_provider(&provider_id) else {
            return;
        };
        let cmd_opt = if is_upgrade {
            resolve_effective_upgrade_cmd(&provider)
        } else {
            provider.install_cmd.clone()
        };
        let Some(cmd_str) = cmd_opt.filter(|s| !s.trim().is_empty()) else {
            self.set_notice(
                true,
                format!(
                    "{} 未配置{}命令，请点击编辑补充",
                    provider.name,
                    if is_upgrade { "升级" } else { "安装" }
                ),
                cx,
            );
            return;
        };
        let action_label = if is_upgrade { "升级" } else { "安装" };
        self.cli_task_busy = Some((
            provider_id.clone(),
            format!("正在{action_label} {}...", provider.name),
        ));
        self.cli_task_log = None;
        self.cli_last_failed_cmd = None;
        cx.notify();

        let home = arbiter_home();
        let all_bins: Vec<String> = self
            .plugin_host
            .providers()
            .into_iter()
            .map(|p| p.bin)
            .collect();
        let pname = provider.name.clone();
        let pname_err = pname.clone();
        let cmd_for_err = cmd_str.clone();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { run_provider_shell_task(&cmd_str, &home, &all_bins) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.cli_task_busy = None;
                let _ = app.plugin_host.reload_providers();
                app.sync_selected_provider();
                app.probe_all_cli_versions(cx);
                match res {
                    Ok(out) => {
                        app.cli_last_failed_cmd = None;
                        app.cli_task_log =
                            Some((false, format!("{pname} {action_label}成功"), out));
                        app.set_notice(false, format!("{pname} {action_label}完成"), cx);
                    }
                    Err(e) => {
                        let msg = format!("{e:#}");
                        app.cli_last_failed_cmd = Some((pname_err, cmd_for_err));
                        app.cli_task_log = Some((
                            true,
                            format!("{pname} {action_label}失败（若需交互确认可点「在终端运行」）"),
                            msg,
                        ));
                        app.set_notice(true, format!("{pname} {action_label}失败"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 一键升级检测到新版本的已安装 CLI Agent（不再盲目全量重跑最新版）
    pub fn run_cli_upgrade_all(&mut self, cx: &mut Context<Self>) {
        if self.cli_task_busy.is_some() {
            self.set_notice(true, "已有安装或升级任务正在执行，请稍候", cx);
            return;
        }
        let targets: Vec<(CliProvider, String)> = self
            .plugin_host
            .all_providers_status()
            .into_iter()
            .filter(|(p, path)| {
                p.enabled
                    && p.id != "shell"
                    && path.is_some()
                    && self
                        .cli_version_statuses
                        .get(&p.id)
                        .is_some_and(|s| s.update_available)
            })
            .filter_map(|(p, _)| resolve_effective_upgrade_cmd(&p).map(|cmd| (p, cmd)))
            .collect();
        if targets.is_empty() {
            self.set_notice(false, "当前已启用 Agent 均已是最新版本，无需升级", cx);
            return;
        }
        let total = targets.len();
        self.cli_task_log = None;
        self.cli_last_failed_cmd = None;
        self.cli_task_busy = Some((
            targets[0].0.id.clone(),
            format!("正在升级新版本 (1/{total})：{}...", targets[0].0.name),
        ));
        cx.notify();

        let home = arbiter_home();
        let all_bins: Vec<String> = self
            .plugin_host
            .providers()
            .into_iter()
            .map(|p| p.bin)
            .collect();

        cx.spawn(async move |this, cx| {
            let mut ok_count = 0usize;
            let mut fail_count = 0usize;
            let mut details = Vec::with_capacity(total);
            let mut first_failed: Option<(String, String)> = None;

            for (idx, (prov, cmd)) in targets.into_iter().enumerate() {
                let pname = prov.name.clone();
                let pid = prov.id.clone();
                let _ = this.update(cx, |app, cx| {
                    app.cli_task_busy = Some((
                        pid.clone(),
                        format!("正在升级新版本 ({}/{total})：{pname}...", idx + 1),
                    ));
                    cx.notify();
                });

                let cmd_run = cmd.clone();
                let prov_probe = prov.clone();
                let (res, ver) = cx
                    .background_executor()
                    .spawn(async move {
                        let r = run_provider_shell_cmd_only(&cmd_run);
                        let v = probe_provider_version(&prov_probe);
                        (r, v)
                    })
                    .await;

                match res {
                    Ok(_) => {
                        ok_count += 1;
                        let ver_hint = ver.map(|v| format!(" ({v})")).unwrap_or_default();
                        details.push(format!("[✓] {pname}{ver_hint}"));
                    }
                    Err(e) => {
                        fail_count += 1;
                        if first_failed.is_none() {
                            first_failed = Some((pname.clone(), cmd));
                        }
                        let brief = format!("{e:#}")
                            .lines()
                            .rev()
                            .find(|l| !l.trim().is_empty())
                            .unwrap_or("升级失败")
                            .chars()
                            .take(120)
                            .collect::<String>();
                        details.push(format!("[✗] {pname}：{brief}"));
                    }
                }
            }

            cx.background_executor()
                .spawn(async move {
                    refresh_env_probe_disk(&home, &all_bins);
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                app.cli_task_busy = None;
                let _ = app.plugin_host.reload_providers();
                app.sync_selected_provider();
                app.probe_all_cli_versions(cx);
                let has_err = fail_count > 0;
                app.cli_last_failed_cmd = first_failed;
                app.cli_task_log = Some((
                    has_err,
                    format!("一键全部升级完成（成功 {ok_count}/{total}，失败 {fail_count}）"),
                    details.join("\n"),
                ));
                app.set_notice(
                    has_err,
                    if has_err {
                        format!("全部升级结束：成功 {ok_count} 个，失败 {fail_count} 个")
                    } else {
                        format!("全部 {ok_count} 个 CLI 升级成功")
                    },
                    cx,
                );
                cx.notify();
            });
        })
        .detach();
    }

    fn run_shell_cmd_in_terminal(
        &mut self,
        tab_title: String,
        cmd: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择左侧工作区以运行终端命令", cx);
            return;
        };
        let Some(shell_prov) = self.plugin_host.find_provider("shell") else {
            self.set_notice(true, "未找到终端 Shell 配置", cx);
            return;
        };
        let existing = self.hub.workspace_terminals(ws_id);
        let mut idx = 1usize;
        let agent_name = loop {
            let c = format!("setup-{idx}");
            if !existing.iter().any(|t| t.agent_name == c && t.is_alive()) {
                break c;
            }
            idx += 1;
        };
        match self.hub.spawn_terminal_with_role(
            ws_id,
            agent_name,
            "worker".to_string(),
            &shell_prov,
            false,
            120,
            36,
        ) {
            Ok(term) => {
                self.close_all_modals();
                self.switch_main_tab(MainTab::Swarm, false, cx);
                self.activate_workspace_terminal(ws_id, Some(term.agent_name.clone()));
                let _ = term.set_custom_title(Some(tab_title));
                let _ = term.inject_bracketed_paste(cmd);
                let fh = self.ensure_terminal_focus_handle(ws_id, &term.agent_name, cx);
                fh.focus(window, cx);
                cx.notify();
            }
            Err(e) => self.set_notice(true, format!("打开终端失败: {e:#}"), cx),
        }
    }

    /// 在当前工作区打开 Shell 终端并直接注入执行安装/升级命令（适配需交互输入密码或确认的场景）
    pub fn run_cli_cmd_in_terminal(
        &mut self,
        provider_name: String,
        cmd: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_shell_cmd_in_terminal(format!("安装/升级 {provider_name}"), cmd, window, cx);
    }

    /// 在当前工作区打开 Shell 终端并直接注入执行 LSP 安装/升级/卸载命令（关闭模态弹窗后聚焦终端）
    pub fn run_lsp_cmd_in_terminal(
        &mut self,
        title: String,
        cmd: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_shell_cmd_in_terminal(format!("LSP · {title}"), cmd, window, cx);
    }

    /// 同步已启用 Agent 卡片骨架（保留本次会话已点击查询过的余量缓存，绝不自动发起外部余量 RPC）
    pub fn sync_agent_quota_cards(&mut self) {
        let active_agents: Vec<(String, String)> = self
            .plugin_host
            .available_providers()
            .into_iter()
            .map(|p| (p.id, p.name))
            .collect();
        let prev_map: HashMap<String, AgentQuotaCard> = self
            .agent_quota_cards
            .iter()
            .filter(|c| c.queried)
            .map(|c| (c.agent_id.clone(), c.clone()))
            .collect();
        let defaults = init_unqueried_agent_cards(&active_agents);
        self.agent_quota_cards = defaults
            .into_iter()
            .map(|d| prev_map.get(&d.agent_id).cloned().unwrap_or(d))
            .collect();
    }

    /// 打开 AI 用量统计弹窗：余量页签秒出不自动查询；用量（本地 Token）保持自动扫描统计
    pub fn open_usage_modal(&mut self, cx: &mut Context<Self>) {
        self.close_all_modals();
        self.sync_agent_quota_cards();
        self.show_usage_modal = true;
        self.refresh_usage_snapshot(cx);
        cx.notify();
    }

    /// 刷新本地 Token 消耗统计（仅统计本地会话 Token，不触发 Agent 套餐余量查询）
    pub fn refresh_usage_snapshot(&mut self, cx: &mut Context<Self>) {
        if self.usage_loading {
            return;
        }
        self.usage_loading = true;
        let range = self.usage_range;
        let only_ws = self.usage_only_current_ws;
        let ws_ctx = if only_ws {
            self.active_workspace_ctx_paths()
        } else {
            None
        };
        let enabled_ids: HashSet<String> = self
            .plugin_host
            .available_providers()
            .into_iter()
            .map(|p| p.id)
            .collect();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let snap = cx
                .background_executor()
                .spawn(async move {
                    match ws_ctx {
                        Some((ws_cwd, mounted, root_dir)) => collect_local_token_usage(
                            range,
                            Some((&ws_cwd, &mounted, &root_dir)),
                            Some(&enabled_ids),
                        ),
                        None => collect_local_token_usage(range, None, Some(&enabled_ids)),
                    }
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.usage_loading = false;
                app.usage_snapshot = Some(snap);
                cx.notify();
            });
        })
        .detach();
    }

    /// 单独按需查询/刷新某张 Agent 卡片的原生套餐余量（点击 Agent 卡片时触发，支持多卡片并发按需查询）
    pub fn refresh_single_quota_card(
        &mut self,
        agent_id: String,
        agent_name: String,
        cx: &mut Context<Self>,
    ) {
        if !self.usage_refreshing_agents.insert(agent_id.clone()) {
            return;
        }
        cx.notify();

        cx.spawn(async move |this, cx| {
            let aid_bg = agent_id.clone();
            let aname_bg = agent_name.clone();
            let card: AgentQuotaCard = cx
                .background_executor()
                .spawn(async move { query_single_agent_native_quota(&aid_bg, &aname_bg) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.usage_refreshing_agents.remove(&agent_id);
                if let Some(slot) = app
                    .agent_quota_cards
                    .iter_mut()
                    .find(|c| c.agent_id == card.agent_id)
                {
                    *slot = card.clone();
                }
                if card.is_error {
                    app.set_notice(
                        true,
                        card.note
                            .unwrap_or_else(|| "未获取到最新套餐余量".to_string()),
                        cx,
                    );
                } else {
                    app.set_notice(
                        false,
                        format!("已查询 {} 原生余量与配置", card.agent_name),
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn active_workspace_ctx_paths(&self) -> Option<(PathBuf, Vec<PathBuf>, PathBuf)> {
        let proj = self.active_project()?;
        let ws = self.active_workspace()?;
        let mounted: Vec<PathBuf> = ws
            .worktree_spec()
            .map(|s| {
                s.mounted_repos
                    .iter()
                    .map(|r| r.worktree_path.clone())
                    .collect()
            })
            .unwrap_or_default();
        let ws_cwd = match mounted.as_slice() {
            [single] => single.clone(),
            _ => ws.effective_dir(&proj).to_path_buf(),
        };
        Some((ws_cwd, mounted, proj.root_path.clone()))
    }

    fn sync_selected_provider(&mut self) {
        let avail = self.plugin_host.available_providers();
        let first_id = avail.first().map(|p| p.id.clone()).unwrap_or_default();
        if !avail.iter().any(|p| p.id == self.selected_provider_id) {
            self.selected_provider_id = first_id.clone();
        }
        if !avail
            .iter()
            .any(|p| p.id == self.session_manual_provider_id)
        {
            self.session_manual_provider_id = first_id;
        }
        self.sync_agent_quota_cards();
    }

    pub fn workspace_relative_path(&self, path: &Path) -> (String, String) {
        if let Some(ws) = self.active_workspace()
            && let Some(spec) = ws.worktree_spec()
        {
            for r in &spec.mounted_repos {
                if let Ok(rel) = path.strip_prefix(&r.worktree_path) {
                    return (
                        r.repo_name.clone(),
                        rel.to_string_lossy().replace('\\', "/"),
                    );
                }
            }
        }
        if let Some(proj) = self.active_project() {
            for r in &proj.discovered_repos {
                if let Ok(rel) = path.strip_prefix(&r.abs_path) {
                    return (r.name.clone(), rel.to_string_lossy().replace('\\', "/"));
                }
            }
            if let Ok(rel) = path.strip_prefix(&proj.root_path) {
                return (proj.name.clone(), rel.to_string_lossy().replace('\\', "/"));
            }
        }
        let fname = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        ("workspace".to_string(), fname)
    }

    pub fn resolved_review_targets(&self, ws_id: WorkspaceId) -> (String, Vec<String>) {
        let live: Vec<_> = self
            .hub
            .workspace_terminals(ws_id)
            .into_iter()
            .filter(|t| t.is_alive())
            .collect();
        if live.is_empty() {
            return ("无在线终端".to_string(), Vec::new());
        }
        if self.review_target.as_deref() == Some("*") && live.len() >= 2 {
            let names = live.iter().map(|t| t.agent_name.clone()).collect();
            return ("全部终端".to_string(), names);
        }
        if let Some(ref sel) = self.review_target
            && live.iter().any(|t| &t.agent_name == sel)
        {
            return (format!("@{sel}"), vec![sel.clone()]);
        }
        let picked = self
            .active_terminal
            .clone()
            .filter(|name| live.iter().any(|t| &t.agent_name == name))
            .or_else(|| {
                live.iter()
                    .find(|t| t.provider_id != "shell")
                    .map(|t| t.agent_name.clone())
            })
            .unwrap_or_else(|| live[0].agent_name.clone());
        (format!("@{picked}"), vec![picked])
    }

    pub fn save_current_code_file(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.current_file.clone() else {
            return;
        };
        if self.current_file_kind != OpenFileKind::Text {
            return;
        }
        if self.current_virtual_uri.is_some()
            || self
                .open_files
                .iter()
                .any(|t| t.path == path && t.virtual_uri.is_some())
        {
            self.set_notice(true, "三方库虚拟源码为只读，禁止解锁编辑或保存", cx);
            return;
        }
        if self.current_file_readonly {
            self.set_notice(true, "当前为只读参考文件，禁止保存修改", cx);
            return;
        }
        let text = self.code_editor.read(cx).text().to_string();
        let (repo_name, rel_path) = self.workspace_relative_path(&path);
        match fs::write(&path, &text) {
            Ok(()) => {
                if let Some(tab) = self
                    .open_files
                    .iter_mut()
                    .find(|t| t.virtual_uri.is_none() && t.path == path)
                {
                    tab.disk_content = text.clone();
                    tab.draft_content = None;
                    tab.dirty = false;
                }
                self.refresh_diffs(cx);
                self.incremental_update_indexed_file(&path, &text, cx);
                self.set_notice(false, format!("已保存: {repo_name}/{rel_path}"), cx);
            }
            Err(e) => self.set_notice(true, format!("保存文件失败: {e}"), cx),
        }
    }

    /// 返回当前工作区可写根目录列表 `(展示名, 根路径)`，用于新建文件与全局搜索替换
    pub fn writable_workspace_roots(&self) -> Vec<(String, PathBuf)> {
        let (Some(proj), Some(ws)) = (self.active_project(), self.active_workspace()) else {
            return Vec::new();
        };
        let mut roots = Vec::new();
        let mut push_unique = |name: String, path: PathBuf| {
            if !path.as_os_str().is_empty()
                && path.is_dir()
                && !roots.iter().any(|(_, existing)| existing == &path)
            {
                roots.push((name, path));
            }
        };
        if let Some(spec) = ws.worktree_spec() {
            for m in &spec.mounted_repos {
                push_unique(m.repo_name.clone(), m.worktree_path.clone());
            }
            push_unique(ws.name.clone(), ws.effective_dir(&proj).to_path_buf());
        } else {
            let eff = ws.effective_dir(&proj).to_path_buf();
            if proj.discovered_repos.is_empty() {
                push_unique(proj.name.clone(), eff);
            } else {
                for r in &proj.discovered_repos {
                    push_unique(r.name.clone(), r.abs_path.clone());
                }
                push_unique(proj.name.clone(), eff);
            }
        }
        roots
    }

    pub fn begin_inline_create(
        &mut self,
        parent_opt: Option<PathBuf>,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let roots = self.writable_workspace_roots();
        if roots.is_empty() {
            self.set_notice(
                true,
                "当前工作区暂无可写目录（请先选择工作区或挂载子仓）",
                cx,
            );
            return;
        }
        self.inline_create_sub = None;
        self.inline_create = None;

        self.code_sub_mode = CodeSubMode::Files;
        if !matches!(self.active_tab, MainTab::Code) {
            self.switch_main_tab(MainTab::Code, false, cx);
        }
        self.code_tree_collapsed = false;

        let parent_dir = parent_opt
            .and_then(|p| if p.is_file() { p.parent().map(Path::to_path_buf) } else { Some(p) })
            .filter(|d| !self.is_path_readonly_in_active_ws(d))
            .or_else(|| {
                self.selected_tree_dir
                    .clone()
                    .filter(|d| {
                        d.is_dir()
                            && !self.is_path_readonly_in_active_ws(d)
                            && roots.iter().any(|(_, r)| d.starts_with(r))
                    })
            })
            .unwrap_or_else(|| roots[0].1.clone());

        self.expanded_dirs.insert(parent_dir.clone());
        self.expand_tree_to_path(&parent_dir);

        let placeholder = if is_dir {
            "目录名（支持多级路径，Enter 创建）"
        } else {
            "文件名（如 api/v2/handler.rs，末尾 / 建目录）"
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| {
            match ev {
                InputEvent::PressEnter { .. } => {
                    if let Some(ic) = this.inline_create.as_mut() {
                        ic.submitting = true;
                    }
                    this.commit_inline_create(window, cx);
                }
                InputEvent::Blur => {
                    let should_cancel = this
                        .inline_create
                        .as_ref()
                        .is_some_and(|ic| !ic.submitting);
                    if should_cancel {
                        this.cancel_inline_create(cx);
                    }
                }
                _ => {}
            }
        });
        input.update(cx, |i, cx| i.focus(window, cx));
        self.inline_create_sub = Some(sub);
        self.inline_create = Some(InlineCreateState {
            parent_dir,
            is_dir,
            input,
            error_msg: None,
            submitting: false,
        });
        cx.notify();
    }

    pub fn cancel_inline_create(&mut self, cx: &mut Context<Self>) {
        self.inline_create_sub = None;
        if self.inline_create.take().is_some() {
            cx.notify();
        }
    }

    pub fn commit_inline_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((raw, parent_dir, default_is_dir)) = self.inline_create.as_ref().map(|ic| {
            (
                ic.input.read(cx).value().trim().to_string(),
                ic.parent_dir.clone(),
                ic.is_dir,
            )
        }) else {
            return;
        };

        let fail_inline = |this: &mut Self, msg: &str, window: &mut Window, cx: &mut Context<Self>| {
            if let Some(ic) = this.inline_create.as_mut() {
                ic.error_msg = Some(msg.to_string());
                ic.submitting = false;
                ic.input.update(cx, |i, cx| i.focus(window, cx));
            }
            cx.notify();
        };

        if raw.is_empty() {
            fail_inline(self, "名称不能为空", window, cx);
            return;
        }
        if raw.starts_with('/') || raw.starts_with('\\') {
            fail_inline(self, "仅支持相对路径，禁止使用绝对路径", window, cx);
            return;
        }
        let has_trailing_sep = raw.ends_with('/') || raw.ends_with('\\');
        let effective_is_dir = default_is_dir || has_trailing_sep;
        let trimmed_end = raw.trim_end_matches(|c| c == '/' || c == '\\');
        if trimmed_end.is_empty() {
            fail_inline(self, "名称不能为空", window, cx);
            return;
        }

        let segments: Vec<&str> = trimmed_end.split(['/', '\\']).collect();
        let has_bad_comp = segments
            .iter()
            .any(|s| s.is_empty() || *s == "." || *s == "..")
            || Path::new(trimmed_end).components().any(|c| {
                matches!(
                    c,
                    std::path::Component::Prefix(_)
                        | std::path::Component::RootDir
                        | std::path::Component::CurDir
                        | std::path::Component::ParentDir
                )
            });
        if has_bad_comp {
            fail_inline(self, "路径不能包含空段、`.`、`..` 或根前缀", window, cx);
            return;
        }

        let mut rel_clean = PathBuf::new();
        for seg in &segments {
            rel_clean.push(seg);
        }
        let target = parent_dir.join(&rel_clean);
        if target.symlink_metadata().is_ok() {
            fail_inline(self, "同名文件、目录或符号链接已存在", window, cx);
            return;
        }

        if effective_is_dir {
            if let Err(e) = fs::create_dir_all(&target) {
                fail_inline(self, &format!("创建目录失败: {e}"), window, cx);
                return;
            }
            self.inline_create = None;
            self.inline_create_sub = None;
            self.expanded_dirs.insert(target.clone());
            self.expand_tree_to_path(&target);
            self.selected_tree_dir = Some(target);
            self.set_notice(false, format!("已创建目录: {}", rel_clean.display()), cx);
            cx.notify();
            return;
        }

        if let Some(parent) = target.parent()
            && let Err(e) = fs::create_dir_all(parent)
        {
            fail_inline(self, &format!("创建父目录失败: {e}"), window, cx);
            return;
        }
        if let Err(e) = fs::write(&target, "") {
            fail_inline(self, &format!("创建文件失败: {e}"), window, cx);
            return;
        }

        self.inline_create = None;
        self.inline_create_sub = None;
        self.expand_tree_to_path(&target);
        self.open_file_for_editing(&target, 0, 0, window, cx);
        self.refresh_diffs(cx);
        if let Some(ws_id) = self.active_workspace_id {
            self.rebuild_overlay_for_workspace(ws_id, cx);
        }
        self.set_notice(false, format!("已创建并打开文件: {}", rel_clean.display()), cx);
    }

    /// 打开文件并立即进入可编辑源码状态（兼容普通文件与 Markdown/HTML，支持历史变更一键编辑）
    pub fn open_file_for_editing(
        &mut self,
        path: &Path,
        line: u32,
        col: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.code_sub_mode = CodeSubMode::Files;
        if !matches!(self.active_tab, MainTab::Code) {
            self.switch_main_tab(MainTab::Code, false, cx);
        }
        self.show_global_search = false;
        self.expand_tree_to_path(path);
        let readonly = self.is_path_readonly_in_active_ws(path);
        self.open_file_at(path, line, col, readonly, true, window, cx);
        if self.current_file_kind == OpenFileKind::Text && doc_preview_kind(path).is_some() {
            self.doc_view_mode = DocViewMode::Split;
            if let Some(tab) = self.open_files.iter_mut().find(|t| t.path == path) {
                tab.doc_view_mode = DocViewMode::Split;
            }
        }
        let ed_weak = self.code_editor.downgrade();
        window.defer(cx, move |window, cx| {
            if let Some(ed) = ed_weak.upgrade() {
                ed.update(cx, |e, cx| e.focus(window, cx));
            }
        });
        cx.notify();
    }

    /// 一键解除当前打开文本文件的只读锁定以便直接调整保存
    pub fn unlock_current_file_for_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.current_file.clone() else {
            return;
        };
        if self.current_file_kind != OpenFileKind::Text {
            return;
        }
        let tab_is_virtual = self
            .open_files
            .iter()
            .any(|t| t.path == path && t.virtual_uri.is_some());
        if self.current_virtual_uri.is_some() || tab_is_virtual {
            self.set_notice(true, "三方库虚拟源码为只读，禁止解锁编辑或保存", cx);
            return;
        }
        self.current_file_readonly = false;
        if let Some(tab) = self
            .open_files
            .iter_mut()
            .find(|t| t.virtual_uri.is_none() && t.path == path)
        {
            tab.readonly = false;
        }
        self.code_editor.update(cx, |ed, cx| {
            ed.set_readonly(false, cx);
            ed.focus(window, cx);
        });
        self.set_notice(false, "已解锁只读保护，可直接编辑并保存", cx);
        cx.notify();
    }

    pub fn save_all_open_files(&mut self, cx: &mut Context<Self>) {
        self.sync_current_tab_state(cx);
        let cur_text = self
            .current_file
            .as_ref()
            .filter(|_| {
                self.current_virtual_uri.is_none() && self.current_file_kind == OpenFileKind::Text
            })
            .map(|_| self.code_editor.read(cx).text().to_string());
        let mut saved_paths: Vec<(PathBuf, String)> = Vec::new();
        let mut errors = Vec::new();
        for tab in &mut self.open_files {
            if tab.kind != OpenFileKind::Text || tab.readonly || tab.virtual_uri.is_some() {
                continue;
            }
            let text_opt = if self.current_virtual_uri.is_none()
                && self.current_file.as_ref() == Some(&tab.path)
            {
                cur_text.clone().filter(|t| *t != tab.disk_content)
            } else {
                tab.draft_content.clone()
            };
            let Some(next_text) = text_opt else {
                continue;
            };
            match fs::write(&tab.path, &next_text) {
                Ok(()) => {
                    saved_paths.push((tab.path.clone(), next_text.clone()));
                    tab.disk_content = next_text;
                    tab.draft_content = None;
                    tab.dirty = false;
                }
                Err(e) => errors.push(format!("{}: {e}", tab.path.display())),
            }
        }
        let saved_cnt = saved_paths.len();
        if saved_cnt > 0 {
            self.refresh_diffs(cx);
            for (p, txt) in saved_paths {
                self.incremental_update_indexed_file(&p, &txt, cx);
            }
        }
        if errors.is_empty() {
            if saved_cnt > 0 {
                self.set_notice(false, format!("已全部保存 {saved_cnt} 个修改文件"), cx);
            } else {
                self.set_notice(false, "当前没有未保存的修改", cx);
            }
        } else {
            self.set_notice(true, format!("部分文件保存失败: {}", errors.join("; ")), cx);
        }
        cx.notify();
    }

    pub fn toggle_editor_auto_save(&mut self, cx: &mut Context<Self>) {
        self.editor_auto_save = !self.editor_auto_save;
        save_editor_auto_save(&arbiter_home(), self.editor_auto_save);
        if self.editor_auto_save {
            self.save_all_dirty_files_silent(cx);
            self.set_notice(false, "已开启文件自动保存（编辑后自动落盘）", cx);
        } else {
            self.set_notice(false, "已关闭文件自动保存（需手动 ⌘S 保存）", cx);
        }
        cx.notify();
    }

    pub fn schedule_debounced_auto_save(&mut self, cx: &mut Context<Self>) {
        self.auto_save_seq = self.auto_save_seq.wrapping_add(1);
        let seq = self.auto_save_seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1000))
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.auto_save_seq == seq && app.editor_auto_save {
                    app.save_all_dirty_files_silent(cx);
                }
            });
        })
        .detach();
    }

    /// 自动保存静默落盘（成功时不弹打扰式 Toast，仅写入失败时报错）
    pub fn save_all_dirty_files_silent(&mut self, cx: &mut Context<Self>) {
        self.sync_current_tab_state(cx);
        let cur_text = self
            .current_file
            .as_ref()
            .filter(|_| {
                self.current_virtual_uri.is_none() && self.current_file_kind == OpenFileKind::Text
            })
            .map(|_| self.code_editor.read(cx).text().to_string());
        let mut saved_paths: Vec<(PathBuf, String)> = Vec::new();
        let mut errors = Vec::new();
        for tab in &mut self.open_files {
            if tab.kind != OpenFileKind::Text
                || tab.readonly
                || tab.virtual_uri.is_some()
                || !tab.dirty
            {
                continue;
            }
            let text_opt = if self.current_virtual_uri.is_none()
                && self.current_file.as_ref() == Some(&tab.path)
            {
                cur_text.clone().filter(|t| *t != tab.disk_content)
            } else {
                tab.draft_content.clone()
            };
            let Some(next_text) = text_opt else {
                tab.dirty = false;
                continue;
            };
            match fs::write(&tab.path, &next_text) {
                Ok(()) => {
                    saved_paths.push((tab.path.clone(), next_text.clone()));
                    tab.disk_content = next_text;
                    tab.draft_content = None;
                    tab.dirty = false;
                }
                Err(e) => errors.push(format!("{}: {e}", tab.path.display())),
            }
        }
        if !saved_paths.is_empty() {
            self.refresh_diffs(cx);
            for (p, txt) in saved_paths {
                self.incremental_update_indexed_file(&p, &txt, cx);
            }
            cx.notify();
        }
        if !errors.is_empty() {
            self.set_notice(true, format!("自动保存失败: {}", errors.join("; ")), cx);
        }
    }

    pub fn can_delete_workspace_path(&self, path: &Path) -> Result<(), &'static str> {
        let norm_path = normalize_lexical_path(path);
        if norm_path.as_os_str().is_empty() {
            return Err("无效路径");
        }
        if self.is_path_readonly_in_active_ws(&norm_path) {
            return Err("只读参考仓库或工作区外路径禁止删除");
        }
        let mut protected_roots: Vec<PathBuf> = self
            .writable_workspace_roots()
            .into_iter()
            .map(|(_, p)| p)
            .collect();
        if let Some(proj) = self.active_project() {
            protected_roots.push(proj.root_path.clone());
            if let Some(ws) = self.active_workspace() {
                protected_roots.push(ws.effective_dir(&proj).to_path_buf());
                if let Some(spec) = ws.worktree_spec() {
                    for m in &spec.mounted_repos {
                        protected_roots.push(m.worktree_path.clone());
                    }
                }
            }
        }
        for root in protected_roots {
            let norm_root = normalize_lexical_path(&root);
            if norm_path == norm_root || norm_root.starts_with(&norm_path) {
                return Err("禁止删除项目根、工作区根、挂载子仓根目录及其上级目录");
            }
        }
        if norm_path
            .components()
            .any(|c| matches!(c, std::path::Component::Normal(name) if name == ".git"))
        {
            return Err("禁止删除 .git 目录及其内部文件");
        }
        Ok(())
    }

    pub fn request_delete_workspace_path(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(reason) = self.can_delete_workspace_path(&path) {
            self.set_notice(true, reason, cx);
            return;
        }
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.cleanup_deleted_workspace_path_state(&path, true, window, cx);
                self.set_notice(false, "目标已不存在，已清理残留状态", cx);
                return;
            }
            Err(e) => {
                self.set_notice(true, format!("读取路径元数据失败: {e}"), cx);
                return;
            }
        };

        let is_symlink = meta.file_type().is_symlink();
        let is_dir = !is_symlink && meta.is_dir();

        let child_count = if is_dir {
            let mut count = 0usize;
            let mut stack = vec![path.clone()];
            while let Some(dir) = stack.pop() {
                if count >= 2000 {
                    break;
                }
                let Ok(entries) = fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    count += 1;
                    if count >= 2000 {
                        break;
                    }
                    if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                        stack.push(entry.path());
                    }
                }
            }
            count
        } else {
            0
        };

        self.sync_current_tab_state(cx);
        let mut dirty_open_tabs = Vec::new();
        let matches_target = |p: &Path| p == path || (is_dir && p.starts_with(&path));
        for tab in &self.open_files {
            if tab.dirty && matches_target(&tab.path) && !dirty_open_tabs.contains(&tab.path) {
                dirty_open_tabs.push(tab.path.clone());
            }
        }
        for (tabs, _) in self.ws_open_files_cache.values() {
            for tab in tabs {
                if tab.dirty && matches_target(&tab.path) && !dirty_open_tabs.contains(&tab.path) {
                    dirty_open_tabs.push(tab.path.clone());
                }
            }
        }

        let (repo_name, rel) = self.workspace_relative_path(&path);
        let rel_display = if rel.is_empty() {
            repo_name
        } else {
            format!("{repo_name}/{rel}")
        };

        let target_info = PendingDeleteFsTarget {
            path,
            rel_display,
            is_dir,
            is_symlink,
            child_count,
            dirty_open_tabs,
            trash_failed_err: None,
        };

        if !is_dir && target_info.dirty_open_tabs.is_empty() {
            self.execute_delete_workspace_path(target_info, false, window, cx);
        } else {
            self.pending_delete_fs_target = Some(target_info);
            cx.notify();
        }
    }

    pub fn confirm_delete_workspace_path(
        &mut self,
        permanent_fallback: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target_info) = self.pending_delete_fs_target.take() else {
            return;
        };
        self.execute_delete_workspace_path(target_info, permanent_fallback, window, cx);
    }

    fn cleanup_deleted_workspace_path_state(
        &mut self,
        target: &Path,
        match_prefix: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_hit = |p: &Path| p == target || (match_prefix && p.starts_with(target));
        self.auto_save_seq = self.auto_save_seq.wrapping_add(1);
        self.open_files.retain(|t| !is_hit(&t.path));
        for (tabs, active_opt) in self.ws_open_files_cache.values_mut() {
            tabs.retain(|t| !is_hit(&t.path));
            if active_opt.as_deref().is_some_and(&is_hit) {
                *active_opt = tabs.first().map(|t| t.path.clone());
            }
        }
        if let Some(Some(p)) = &self.pending_ws_file_restore
            && is_hit(p)
        {
            self.pending_ws_file_restore = None;
        }
        if self.current_file.as_deref().is_some_and(&is_hit) {
            self.current_file = None;
            if let Some(next_path) = self.open_files.first().map(|t| t.path.clone()) {
                self.activate_open_file_tab(next_path, window, cx);
            } else {
                self.clear_active_editor(window, cx);
            }
        }
        self.expanded_dirs.retain(|d| !is_hit(d));
        if self.selected_tree_dir.as_deref().is_some_and(&is_hit) {
            self.selected_tree_dir = None;
        }
        if self
            .inline_create
            .as_ref()
            .is_some_and(|ic| is_hit(&ic.parent_dir))
        {
            self.inline_create = None;
            self.inline_create_sub = None;
        }
        self.refresh_diffs(cx);
        if let Some(ws_id) = self.active_workspace_id {
            self.rebuild_overlay_for_workspace(ws_id, cx);
        }
    }

    fn execute_delete_workspace_path(
        &mut self,
        target_info: PendingDeleteFsTarget,
        permanent_fallback: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(reason) = self.can_delete_workspace_path(&target_info.path) {
            self.set_notice(true, reason, cx);
            return;
        }
        let target = target_info.path.clone();
        let is_dir = target_info.is_dir;

        // 1-3: 作废防抖定时器并一次性批量清理所有匹配 Tab，避开切 Tab 同步写回
        let is_hit = |p: &Path| p == target.as_path() || (is_dir && p.starts_with(&target));
        self.auto_save_seq = self.auto_save_seq.wrapping_add(1);
        self.open_files.retain(|t| !is_hit(&t.path));
        for (tabs, active_opt) in self.ws_open_files_cache.values_mut() {
            tabs.retain(|t| !is_hit(&t.path));
            if active_opt.as_deref().is_some_and(&is_hit) {
                *active_opt = tabs.first().map(|t| t.path.clone());
            }
        }
        if let Some(Some(p)) = &self.pending_ws_file_restore
            && is_hit(p)
        {
            self.pending_ws_file_restore = None;
        }
        if self.current_file.as_deref().is_some_and(&is_hit) {
            self.current_file = None;
            if let Some(next_path) = self.open_files.first().map(|t| t.path.clone()) {
                self.activate_open_file_tab(next_path, window, cx);
            } else {
                self.clear_active_editor(window, cx);
            }
        }

        // 4: 执行落盘删除（优先废纸篓，失败回写降级弹窗）
        if !permanent_fallback {
            match trash::delete(&target) {
                Ok(()) => {}
                Err(e) => {
                    let is_not_found = fs::symlink_metadata(&target)
                        .is_err_and(|io_err| io_err.kind() == std::io::ErrorKind::NotFound);
                    if !is_not_found {
                        let mut retry = target_info;
                        retry.trash_failed_err = Some(e.to_string());
                        self.pending_delete_fs_target = Some(retry);
                        cx.notify();
                        return;
                    }
                }
            }
        } else {
            let rm_res = if is_dir && !target_info.is_symlink {
                fs::remove_dir_all(&target)
            } else {
                fs::remove_file(&target)
            };
            match rm_res {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    let mut retry = target_info;
                    retry.trash_failed_err = Some(format!("永久删除失败: {e}"));
                    self.pending_delete_fs_target = Some(retry);
                    cx.notify();
                    return;
                }
            }
        }
        self.pending_delete_fs_target = None;

        // 5-6: 清理文件树展开态/选中态并刷新 Diff 与索引
        self.expanded_dirs.retain(|d| !is_hit(d));
        if self.selected_tree_dir.as_deref().is_some_and(&is_hit) {
            self.selected_tree_dir = None;
        }
        if self
            .inline_create
            .as_ref()
            .is_some_and(|ic| is_hit(&ic.parent_dir))
        {
            self.inline_create = None;
            self.inline_create_sub = None;
        }
        self.refresh_diffs(cx);
        if let Some(ws_id) = self.active_workspace_id {
            self.rebuild_overlay_for_workspace(ws_id, cx);
        }
        let action_label = if permanent_fallback {
            "已永久删除"
        } else {
            "已移入废纸篓"
        };
        self.set_notice(false, format!("{action_label}: {}", target_info.rel_display), cx);
    }

    pub fn trigger_editor_find_or_replace(
        &mut self,
        replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cur_path) = self.current_file.clone() else {
            self.set_notice(true, "请先打开一个文本文件再执行查找替换", cx);
            return;
        };
        if self.current_file_kind != OpenFileKind::Text {
            self.set_notice(true, "仅文本文件支持查找与替换", cx);
            return;
        }
        if doc_preview_kind(&cur_path).is_some() && self.doc_view_mode == DocViewMode::Preview {
            self.doc_view_mode = DocViewMode::Source;
            if let Some(tab) = self.open_files.iter_mut().find(|t| t.path == cur_path) {
                tab.doc_view_mode = DocViewMode::Source;
            }
        }
        self.file_find_open = true;
        if replace {
            self.file_replace_open = true;
        }
        let selected = self
            .code_editor
            .read_with(cx, |ed, _| ed.selected_text().to_string());
        let had_selected = !selected.is_empty() && !selected.contains('\n');
        if had_selected {
            self.file_find_input
                .update(cx, |i, cx| i.set_value(selected, window, cx));
        }
        self.recompute_file_find_matches(true, window, cx);
        let focus_replace =
            replace && !had_selected && !self.file_find_input.read(cx).value().is_empty();
        let target_input = if focus_replace {
            self.file_replace_input.clone()
        } else {
            self.file_find_input.clone()
        };
        window.defer(cx, move |window, cx| {
            target_input.update(cx, |i, cx| {
                i.focus(window, cx);
                i.select_all(window, cx);
            });
        });
        cx.notify();
    }

    pub fn close_file_find_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.file_find_open = false;
        self.file_find_matches.clear();
        self.file_find_active_idx = 0;
        self.file_find_error = None;
        self.editor_search_ranges.set(Vec::new(), cx);
        let ed_weak = self.code_editor.downgrade();
        window.defer(cx, move |window, cx| {
            if let Some(ed) = ed_weak.upgrade() {
                ed.update(cx, |e, cx| e.focus(window, cx));
            }
        });
        cx.notify();
    }

    fn build_file_find_regex(&self, query: &str) -> anyhow::Result<regex::Regex> {
        let opts = WorkspaceSearchOptions {
            query: query.to_string(),
            case_sensitive: self.file_find_case_sensitive,
            whole_word: self.file_find_whole_word,
            use_regex: self.file_find_use_regex,
            file_filter: String::new(),
        };
        build_search_regex(&opts)
    }

    pub fn refresh_file_find_decorations_only(&mut self, cx: &mut Context<Self>) {
        let query = self.file_find_input.read(cx).value().to_string();
        if query.is_empty()
            || self.current_file.is_none()
            || self.current_file_kind != OpenFileKind::Text
        {
            self.file_find_matches.clear();
            self.file_find_active_idx = 0;
            self.file_find_error = None;
            self.editor_search_ranges.set(Vec::new(), cx);
            return;
        }
        let re = match self.build_file_find_regex(&query) {
            Ok(r) => {
                self.file_find_error = None;
                r
            }
            Err(e) => {
                self.file_find_matches.clear();
                self.file_find_active_idx = 0;
                self.file_find_error = Some(e.to_string());
                self.editor_search_ranges.set(Vec::new(), cx);
                return;
            }
        };
        let text = self.code_editor.read(cx).value().to_string();
        let mut matches = Vec::new();
        for m in re.find_iter(&text) {
            if m.start() < m.end() {
                matches.push((m.start(), m.end()));
                if matches.len() >= 5000 {
                    break;
                }
            }
        }
        if matches.is_empty() {
            self.file_find_active_idx = 0;
        } else if self.file_find_active_idx >= matches.len() {
            self.file_find_active_idx = matches.len() - 1;
        }
        self.file_find_matches = matches;
        self.apply_file_find_range_decorations(cx);
    }

    fn apply_file_find_range_decorations(&self, cx: &mut Context<Self>) {
        let mut ranges = Vec::with_capacity(self.file_find_matches.len() + 1);
        for (idx, &(s, e)) in self.file_find_matches.iter().enumerate() {
            if idx == self.file_find_active_idx {
                ranges.push(
                    RangeDecoration::new(s..e)
                        .with_style(RangeDecorationStyle::Fill)
                        .with_color(hsla(0.08, 0.95, 0.52, 0.42)),
                );
                ranges.push(
                    RangeDecoration::new(s..e)
                        .with_style(RangeDecorationStyle::Frame)
                        .with_color(hsla(0.08, 0.95, 0.48, 0.92)),
                );
            } else {
                ranges.push(
                    RangeDecoration::new(s..e)
                        .with_style(RangeDecorationStyle::Fill)
                        .with_color(hsla(0.14, 0.90, 0.55, 0.24)),
                );
            }
        }
        self.editor_search_ranges.set(ranges, cx);
    }

    fn scroll_editor_to_byte_offset(
        &mut self,
        byte_offset: usize,
        select_range: Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.code_editor.update(cx, |editor, cx| {
            let text = editor.text().clone();
            let clamped = byte_offset.min(text.len());
            let pos = text.offset_to_position(clamped);
            editor.unfold_at(pos, cx);
            if let Some(r) = select_range {
                editor.set_selected_range(r, cx);
            } else {
                editor.set_cursor_position(pos, window, cx);
            }
            let lh = editor.line_height().map(f32::from).unwrap_or(20.0) as f64;
            let bh = f32::from(editor.input_bounds().size.height) as f64;
            let view_h = if bh > 40.0 { bh } else { 420.0 };
            let target_y = ((pos.line as f64) * lh - view_h * 0.35).max(0.0);
            editor.set_scroll_y_f64(-target_y, cx);
            editor.refresh(cx);
        });
    }

    pub fn recompute_file_find_matches(
        &mut self,
        jump_to_nearest: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_file_find_decorations_only(cx);
        if jump_to_nearest && !self.file_find_matches.is_empty() {
            let cursor_offset = self.code_editor.read_with(cx, |ed, _| {
                let text = ed.text();
                text.position_to_offset(&ed.cursor_position())
            });
            let idx = self
                .file_find_matches
                .iter()
                .position(|&(s, _)| s >= cursor_offset)
                .unwrap_or(0);
            self.file_find_active_idx = idx;
            self.apply_file_find_range_decorations(cx);
            let (s, e) = self.file_find_matches[idx];
            self.scroll_editor_to_byte_offset(s, Some(s..e), window, cx);
        }
        cx.notify();
    }

    pub fn step_file_find_match(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.file_find_matches.is_empty() {
            return;
        }
        let len = self.file_find_matches.len() as isize;
        let next = (self.file_find_active_idx as isize + delta).rem_euclid(len) as usize;
        self.file_find_active_idx = next;
        self.apply_file_find_range_decorations(cx);
        let (s, e) = self.file_find_matches[next];
        self.scroll_editor_to_byte_offset(s, Some(s..e), window, cx);
        cx.notify();
    }

    /// 单个替换：替换当前选中的匹配项并自动跳到下一处（支持正则表达式捕获组如 $1）
    pub fn replace_current_in_file_match(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.current_file.is_none() || self.current_file_kind != OpenFileKind::Text {
            return;
        }
        if self.current_file_readonly {
            self.set_notice(true, "当前为只读文件，请先点击「解锁编辑」后再替换", cx);
            return;
        }
        if self.file_find_matches.is_empty() {
            self.recompute_file_find_matches(true, window, cx);
            return;
        }
        let query = self.file_find_input.read(cx).value().to_string();
        let re = match self.build_file_find_regex(&query) {
            Ok(r) => r,
            Err(e) => {
                self.file_find_error = Some(e.to_string());
                cx.notify();
                return;
            }
        };
        let replacement_raw = self.file_replace_input.read(cx).value().to_string();
        let idx = self
            .file_find_active_idx
            .min(self.file_find_matches.len() - 1);
        let (start, end) = self.file_find_matches[idx];
        let text = self.code_editor.read(cx).value().to_string();
        if end > text.len()
            || start > end
            || !text.is_char_boundary(start)
            || !text.is_char_boundary(end)
        {
            self.recompute_file_find_matches(true, window, cx);
            return;
        }
        let slice = &text[start..end];
        let replaced_fragment = if self.file_find_use_regex {
            re.replace(slice, replacement_raw.as_str()).into_owned()
        } else {
            replacement_raw
        };
        let next_search_from = start + replaced_fragment.len();

        self.code_editor.update(cx, |ed, cx| {
            ed.set_selected_range(start..end, cx);
            ed.replace(replaced_fragment, window, cx);
        });
        self.sync_current_tab_state(cx);
        self.refresh_file_find_decorations_only(cx);
        if !self.file_find_matches.is_empty() {
            let next_idx = self
                .file_find_matches
                .iter()
                .position(|&(s, _)| s >= next_search_from)
                .unwrap_or(0);
            self.file_find_active_idx = next_idx;
            self.apply_file_find_range_decorations(cx);
            let (ns, ne) = self.file_find_matches[next_idx];
            self.scroll_editor_to_byte_offset(ns, Some(ns..ne), window, cx);
        }
        if self.editor_auto_save {
            self.schedule_debounced_auto_save(cx);
        }
        cx.notify();
    }

    /// 全部替换：替换当前文件内所有匹配项并支持完整 Undo 与正则捕获组
    pub fn replace_all_in_file_matches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.current_file.is_none() || self.current_file_kind != OpenFileKind::Text {
            return;
        }
        if self.current_file_readonly {
            self.set_notice(true, "当前为只读文件，请先点击「解锁编辑」后再替换", cx);
            return;
        }
        let query = self.file_find_input.read(cx).value().to_string();
        if query.is_empty() {
            return;
        }
        let re = match self.build_file_find_regex(&query) {
            Ok(r) => {
                self.file_find_error = None;
                r
            }
            Err(e) => {
                self.file_find_error = Some(e.to_string());
                cx.notify();
                return;
            }
        };
        let text = self.code_editor.read(cx).value().to_string();
        let count = re.find_iter(&text).filter(|m| m.start() < m.end()).count();
        if count == 0 {
            self.set_notice(false, "当前文件中未找到可替换的匹配项", cx);
            return;
        }
        let replacement_raw = self.file_replace_input.read(cx).value().to_string();
        let next_text = if self.file_find_use_regex {
            re.replace_all(&text, replacement_raw.as_str()).into_owned()
        } else {
            re.replace_all(&text, regex::NoExpand(replacement_raw.as_str()))
                .into_owned()
        };
        self.code_editor.update(cx, |ed, cx| {
            ed.replace_all(next_text, window, cx);
        });
        self.sync_current_tab_state(cx);
        self.refresh_file_find_decorations_only(cx);
        if self.editor_auto_save {
            self.schedule_debounced_auto_save(cx);
        }
        self.set_notice(false, format!("已在当前文件替换 {count} 处匹配"), cx);
        cx.notify();
    }

    pub fn open_workspace_search_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_all_modals();
        self.show_global_search = true;
        self.global_search_tab = GlobalSearchTab::FullText;
        let selected = self
            .code_editor
            .read_with(cx, |ed, _| ed.selected_text().to_string())
            .trim()
            .to_string();
        if !selected.is_empty() && !selected.contains('\n') {
            self.ws_search_query_input
                .update(cx, |i, cx| i.set_value(selected, window, cx));
            self.run_workspace_text_search(cx);
        }
        self.ws_search_query_input
            .update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    pub fn run_workspace_text_search(&mut self, cx: &mut Context<Self>) {
        let query = self.ws_search_query_input.read(cx).value().to_string();
        if query.is_empty() {
            self.ws_search_summary = None;
            self.ws_replace_confirm_pending = false;
            cx.notify();
            return;
        }
        let roots = self.writable_workspace_roots();
        if roots.is_empty() {
            self.set_notice(true, "当前工作区暂无可搜索目录", cx);
            return;
        }
        let opts = WorkspaceSearchOptions {
            query,
            case_sensitive: self.ws_search_case_sensitive,
            whole_word: self.ws_search_whole_word,
            use_regex: self.ws_search_use_regex,
            file_filter: self.ws_search_filter_input.read(cx).value().to_string(),
        };
        if let Err(e) = build_search_regex(&opts) {
            self.set_notice(true, format!("{e:#}"), cx);
            return;
        }
        self.ws_search_loading = true;
        self.ws_replace_confirm_pending = false;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { scan_workspace_text(&roots, &opts, MAX_SEARCH_MATCHES) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.ws_search_loading = false;
                match res {
                    Ok(summary) => app.ws_search_summary = Some(summary),
                    Err(e) => app.set_notice(true, format!("搜索失败: {e:#}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn sync_replaced_file_in_editor(
        &mut self,
        path: &Path,
        new_content: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.open_files.iter_mut().find(|t| t.path == path) {
            tab.disk_content = new_content.to_string();
            tab.draft_content = None;
            tab.dirty = false;
        }
        if self.current_file.as_deref() == Some(path)
            && self.current_file_kind == OpenFileKind::Text
        {
            let text_owned = new_content.to_string();
            let was_ro = self.current_file_readonly;
            self.code_editor.update(cx, |ed, cx| {
                if was_ro {
                    ed.set_readonly(false, cx);
                }
                ed.set_value(text_owned, window, cx);
                if was_ro {
                    ed.set_readonly(true, cx);
                }
            });
        }
    }

    pub fn replace_single_match_action(
        &mut self,
        path: PathBuf,
        start_byte: usize,
        end_byte: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opts = WorkspaceSearchOptions {
            query: self.ws_search_query_input.read(cx).value().to_string(),
            case_sensitive: self.ws_search_case_sensitive,
            whole_word: self.ws_search_whole_word,
            use_regex: self.ws_search_use_regex,
            file_filter: String::new(),
        };
        let re = match build_search_regex(&opts) {
            Ok(r) => r,
            Err(e) => {
                self.set_notice(true, format!("{e:#}"), cx);
                return;
            }
        };
        let replacement = self.ws_search_replace_input.read(cx).value().to_string();
        match replace_in_file(
            &path,
            &re,
            &replacement,
            opts.use_regex,
            Some((start_byte, end_byte)),
        ) {
            Ok((cnt, new_content)) => {
                self.sync_replaced_file_in_editor(&path, &new_content, window, cx);
                self.refresh_diffs(cx);
                if let Some(ws_id) = self.active_workspace_id {
                    self.rebuild_overlay_for_workspace(ws_id, cx);
                }
                self.run_workspace_text_search(cx);
                self.set_notice(false, format!("已替换 {cnt} 处匹配"), cx);
            }
            Err(e) => self.set_notice(true, format!("替换失败: {e:#}"), cx),
        }
    }

    pub fn replace_file_matches_action(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opts = WorkspaceSearchOptions {
            query: self.ws_search_query_input.read(cx).value().to_string(),
            case_sensitive: self.ws_search_case_sensitive,
            whole_word: self.ws_search_whole_word,
            use_regex: self.ws_search_use_regex,
            file_filter: String::new(),
        };
        let re = match build_search_regex(&opts) {
            Ok(r) => r,
            Err(e) => {
                self.set_notice(true, format!("{e:#}"), cx);
                return;
            }
        };
        let replacement = self.ws_search_replace_input.read(cx).value().to_string();
        match replace_in_file(&path, &re, &replacement, opts.use_regex, None) {
            Ok((cnt, new_content)) => {
                self.sync_replaced_file_in_editor(&path, &new_content, window, cx);
                self.refresh_diffs(cx);
                if let Some(ws_id) = self.active_workspace_id {
                    self.rebuild_overlay_for_workspace(ws_id, cx);
                }
                self.run_workspace_text_search(cx);
                self.set_notice(false, format!("已在该文件内替换 {cnt} 处匹配"), cx);
            }
            Err(e) => self.set_notice(true, format!("替换失败: {e:#}"), cx),
        }
    }

    pub fn confirm_replace_all_in_workspace(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ws_replace_confirm_pending = false;
        let Some(summary) = self.ws_search_summary.clone() else {
            return;
        };
        let opts = WorkspaceSearchOptions {
            query: self.ws_search_query_input.read(cx).value().to_string(),
            case_sensitive: self.ws_search_case_sensitive,
            whole_word: self.ws_search_whole_word,
            use_regex: self.ws_search_use_regex,
            file_filter: String::new(),
        };
        let re = match build_search_regex(&opts) {
            Ok(r) => r,
            Err(e) => {
                self.set_notice(true, format!("{e:#}"), cx);
                return;
            }
        };
        let replacement = self.ws_search_replace_input.read(cx).value().to_string();
        let mut total_cnt = 0usize;
        let mut file_cnt = 0usize;
        let mut errors = Vec::new();
        for grp in &summary.groups {
            match replace_in_file(&grp.abs_path, &re, &replacement, opts.use_regex, None) {
                Ok((cnt, new_content)) if cnt > 0 => {
                    total_cnt += cnt;
                    file_cnt += 1;
                    self.sync_replaced_file_in_editor(&grp.abs_path, &new_content, window, cx);
                }
                Ok(_) => {}
                Err(e) => errors.push(format!("{}: {e}", grp.rel_path)),
            }
        }
        if file_cnt > 0 {
            self.refresh_diffs(cx);
            if let Some(ws_id) = self.active_workspace_id {
                self.rebuild_overlay_for_workspace(ws_id, cx);
            }
        }
        self.run_workspace_text_search(cx);
        if errors.is_empty() {
            self.set_notice(
                false,
                format!("全局替换完成：共在 {file_cnt} 个文件中替换 {total_cnt} 处匹配"),
                cx,
            );
        } else {
            self.set_notice(
                true,
                format!(
                    "已替换 {total_cnt} 处（{file_cnt} 个文件），部分失败: {}",
                    errors.join("; ")
                ),
                cx,
            );
        }
    }

    pub fn send_current_location_to_terminal(&mut self, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let Some(file) = self.current_file.clone() else {
            self.set_notice(true, "请先打开一个源码文件", cx);
            return;
        };
        let line = self
            .code_editor
            .read_with(cx, |ed, _| ed.cursor_position().line as usize + 1);
        let (target_label, targets) = self.resolved_review_targets(ws_id);
        if targets.is_empty() {
            self.set_notice(true, "当前工作区暂无在线终端", cx);
            return;
        }
        let (repo_name, rel_path) = self.workspace_relative_path(&file);
        let loc = if repo_name == "workspace" {
            file.display().to_string()
        } else {
            format!("@{repo_name}/{rel_path}")
        };
        let msg = if self.current_file_kind == OpenFileKind::Text {
            format!("请重点查看代码位置: {loc}#L{line}")
        } else {
            format!("请重点查看文件: {loc}")
        };
        let mut ok_cnt = 0usize;
        let mut last_err = None;
        for agent in &targets {
            match self.hub.dispatch_human_message(ws_id, agent, msg.clone()) {
                Ok(()) => ok_cnt += 1,
                Err(e) => last_err = Some(e),
            }
        }
        if ok_cnt > 0 {
            self.set_notice(false, format!("已发送定位到 {target_label}"), cx);
        } else if let Some(e) = last_err {
            self.set_notice(true, format!("发送失败: {e:#}"), cx);
        }
    }

    pub fn discard_diff_file_action(
        &mut self,
        repo_name: String,
        repo_path: PathBuf,
        rel_path: String,
        kind: FileChangeKind,
        cx: &mut Context<Self>,
    ) {
        match discard_file_changes(&repo_path, &rel_path, kind) {
            Ok(()) => {
                if self
                    .selected_diff_file
                    .as_ref()
                    .is_some_and(|(rn, _, rp)| rn == &repo_name && rp == &rel_path)
                {
                    self.selected_diff_file = None;
                    self.current_diff = None;
                    self.diff_sel_start = None;
                    self.diff_sel_end = None;
                }
                for group in &mut self.diff_groups {
                    if group.repo_name == repo_name {
                        group.files.retain(|f| f.rel_path != rel_path);
                    }
                }
                self.diff_groups.retain(|g| !g.files.is_empty());
                for st in &mut self.repo_git_statuses {
                    if st.repo_name == repo_name {
                        st.files.retain(|f| f.rel_path != rel_path);
                    }
                }
                if let Some(ws_id) = self.active_workspace_id {
                    self.ws_git_cache.insert(
                        ws_id,
                        (self.repo_git_statuses.clone(), self.diff_groups.clone()),
                    );
                }
                cx.notify();
                self.refresh_diffs(cx);
                self.set_notice(
                    false,
                    format!("已还原未提交变更: {repo_name}/{rel_path}"),
                    cx,
                );
            }
            Err(e) => self.set_notice(true, format!("{e:#}"), cx),
        }
    }

    pub fn commit_repo_from_diff(
        &mut self,
        repo_name: String,
        repo_path: PathBuf,
        and_push: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self.diff_commit_inputs.get(&repo_name).cloned() else {
            return;
        };
        let msg = input.read(cx).value().trim().to_string();
        if msg.is_empty() {
            self.set_notice(true, format!("请先填写 {repo_name} 的 Commit 说明"), cx);
            return;
        }
        let all_files: Vec<String> = self
            .diff_groups
            .iter()
            .find(|g| g.repo_name == repo_name)
            .map(|g| g.files.iter().map(|f| f.rel_path.clone()).collect())
            .unwrap_or_default();
        let selected: Vec<String> = all_files
            .iter()
            .filter(|rp| {
                !self
                    .diff_unchecked_files
                    .contains(&(repo_name.clone(), (*rp).clone()))
            })
            .cloned()
            .collect();
        let selected_opt = if selected.len() == all_files.len() {
            None
        } else {
            if selected.is_empty() {
                self.set_notice(true, format!("{repo_name} 未勾选任何变更文件"), cx);
                return;
            }
            Some(selected)
        };
        match commit_selected_changes(&repo_path, &msg, selected_opt.as_deref()) {
            Ok(summary) => {
                input.update(cx, |i, cx| i.set_value("", window, cx));
                self.diff_unchecked_files.retain(|(rn, _)| rn != &repo_name);
                self.selected_diff_file = None;
                self.current_diff = None;
                self.viewing_commit_diff = None;
                if and_push {
                    let push_res = push_repo(&repo_path, &repo_name);
                    self.refresh_diffs(cx);
                    if push_res.success {
                        self.set_notice(
                            false,
                            format!(
                                "[{repo_name}] 已提交并推送: {summary} ({})",
                                push_res.summary
                            ),
                            cx,
                        );
                    } else {
                        self.git_last_report = Some((
                            false,
                            format!("[{repo_name}] 提交成功但推送失败"),
                            push_res.raw_output.clone(),
                        ));
                        self.set_notice(
                            true,
                            format!("[{repo_name}] 已提交，但推送失败: {}", push_res.summary),
                            cx,
                        );
                    }
                } else {
                    self.refresh_diffs(cx);
                    self.set_notice(false, format!("[{repo_name}] 提交成功: {summary}"), cx);
                }
            }
            Err(e) => self.set_notice(true, format!("[{repo_name}] 提交失败: {e:#}"), cx),
        }
    }

    pub fn send_diff_summary_to_ai(&mut self, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        if self.diff_groups.is_empty() {
            self.refresh_diffs(cx);
            self.set_notice(false, "正在刷新变更状态，请稍候重试", cx);
            return;
        }
        let (target_label, targets) = self.resolved_review_targets(ws_id);
        if targets.is_empty() {
            self.set_notice(true, "当前工作区暂无在线终端，请先新建终端", cx);
            return;
        }

        let mut lines = vec!["请帮我全面 Code Review 当前工作区以下 Git 变更（重点排查逻辑漏洞、边界异常与潜在回归）：".to_string()];
        for g in &self.diff_groups {
            lines.push(format!("\n### {} [{}]", g.repo_name, g.branch));
            for f in g.files.iter().take(30) {
                lines.push(format!("- [{}] {}", f.kind.badge(), f.rel_path));
            }
        }
        let msg = lines.join("\n");
        let mut ok_cnt = 0usize;
        let mut last_err = None;
        for agent in &targets {
            match self.hub.dispatch_human_message(ws_id, agent, msg.clone()) {
                Ok(()) => ok_cnt += 1,
                Err(e) => last_err = Some(e),
            }
        }
        if ok_cnt > 0 {
            self.set_notice(false, format!("已发送变更审查请求给 {target_label}"), cx);
        } else if let Some(e) = last_err {
            self.set_notice(true, format!("发送 Review 失败: {e:#}"), cx);
        }
    }

    pub fn restore_saved_terminals(&mut self, cx: &mut Context<Self>) {
        if let Some(ws_id) = self.active_workspace_id {
            self.restore_saved_terminals_for(ws_id, false, cx);
        }
    }

    pub fn restore_saved_terminals_for(
        &mut self,
        ws_id: WorkspaceId,
        silent: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.hub.workspace_terminals(ws_id).is_empty() {
            return;
        }
        let saved = self.hub.load_saved_terminals(ws_id);
        if saved.is_empty() {
            return;
        }
        let all_ws_ids = self.all_workspace_ids();
        let claimed_owners = self.hub.all_claimed_session_owners(&all_ws_ids);
        let cur_record_sids: HashSet<(String, String)> = self
            .hub
            .workspace_session_records(ws_id)
            .into_iter()
            .filter(|r| r.provider_id != "shell")
            .map(|r| (r.provider_id, r.session_id))
            .collect();
        let mut live_elsewhere: HashSet<(String, String)> = HashSet::new();
        for wid in &all_ws_ids {
            if *wid == ws_id {
                continue;
            }
            for t in self.hub.workspace_terminals(*wid) {
                if t.is_alive()
                    && t.provider_id != "shell"
                    && let Some(sid) = t.session_id()
                {
                    live_elsewhere.insert((t.provider_id.clone(), sid));
                }
            }
        }
        let mut ok_count = 0usize;
        let mut skipped_dup = false;
        let mut preferred_active: Option<String> = None;

        for entry in saved {
            let Some(provider) = self.plugin_host.find_provider(&entry.provider_id) else {
                continue;
            };
            let sid_to_use = entry.session_id.clone();
            let title_fallback = entry.session_title.clone();
            if let Some(ref sid) = sid_to_use
                && entry.provider_id != "shell"
            {
                let key = (entry.provider_id.clone(), sid.clone());
                let owned_by_other = !cur_record_sids.contains(&key)
                    && claimed_owners.get(&key).is_some_and(|&owner| owner != ws_id);
                if owned_by_other {
                    self.hub
                        .purge_misplaced_saved_terminal(ws_id, &entry.provider_id, sid);
                }
                if live_elsewhere.contains(&key) || owned_by_other {
                    skipped_dup = true;
                    continue;
                }
            }

            // 彻底禁止未绑定 session_id 时调用 `-c` 跨工作区抢占最近会话；
            // 有明确 session_id 则精确恢复，无则开启全新干净会话。
            if let Ok(term) = self.hub.spawn_terminal_full(
                ws_id,
                entry.agent_name.clone(),
                entry.role,
                &provider,
                false,
                sid_to_use,
                120,
                36,
            ) {
                if let Some(st) = title_fallback {
                    if entry.auto_titled {
                        term.set_auto_session_title(st);
                    } else {
                        term.set_session_title(Some(st));
                    }
                }
                if let Some(ct) = entry.custom_title {
                    term.set_custom_title(Some(ct));
                }
                if entry.is_active {
                    preferred_active = Some(term.agent_name.clone());
                }
                ok_count += 1;
            }
        }
        if skipped_dup {
            self.hub.persist_workspace_terminals(ws_id);
        }
        let terms = self.hub.workspace_terminals(ws_id);
        let chosen = preferred_active.or_else(|| terms.first().map(|t| t.agent_name.clone()));
        if self.active_workspace_id == Some(ws_id) {
            self.activate_workspace_terminal(ws_id, chosen);
        } else if let Some(name) = chosen {
            self.ws_active_terminal_cache.insert(ws_id, name.clone());
            for t in &terms {
                t.set_focused(t.agent_name == name);
            }
            self.hub.persist_workspace_terminals(ws_id);
        }
        if !silent && ok_count > 0 {
            self.set_notice(false, format!("已自动打开 {ok_count} 个上次未关闭终端"), cx);
        }
        cx.notify();
    }

    pub fn restart_exited_terminal(
        &mut self,
        ws_id: WorkspaceId,
        agent_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(existing) = self
            .hub
            .workspace_terminals(ws_id)
            .into_iter()
            .find(|t| t.agent_name == agent_name)
        else {
            return;
        };
        let Some(provider) = self.plugin_host.find_provider(&existing.provider_id) else {
            self.set_notice(
                true,
                format!("未找到 CLI Provider: {}", existing.provider_id),
                cx,
            );
            return;
        };
        let role = existing.role.clone();
        let session_id = existing.session_id();
        let old_session_title = existing.session_title();
        let old_auto_titled = existing.auto_titled();
        let old_custom_title = existing.custom_title();
        match self.hub.spawn_terminal_full(
            ws_id,
            agent_name.clone(),
            role,
            &provider,
            false,
            session_id,
            120,
            36,
        ) {
            Ok(term) => {
                if let Some(st) = old_session_title {
                    if old_auto_titled {
                        term.set_auto_session_title(st);
                    } else {
                        term.set_session_title(Some(st));
                    }
                }
                if let Some(ct) = old_custom_title {
                    term.set_custom_title(Some(ct));
                }
                self.activate_workspace_terminal(ws_id, Some(term.agent_name.clone()));
                let fh = self.ensure_terminal_focus_handle(ws_id, &term.agent_name, cx);
                fh.focus(window, cx);
                cx.notify();
            }
            Err(e) => self.set_notice(true, format!("重新连接终端失败: {e:#}"), cx),
        }
    }

    pub fn open_sessions_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_all_modals();
        self.show_sessions_modal = true;
        self.pending_delete_session = None;
        let avail: Vec<_> = self
            .plugin_host
            .available_providers()
            .into_iter()
            .filter(|p| p.id != "shell")
            .collect();
        if self.selected_provider_id != "shell"
            && avail.iter().any(|p| p.id == self.selected_provider_id)
        {
            self.session_manual_provider_id = self.selected_provider_id.clone();
        } else if !avail
            .iter()
            .any(|p| p.id == self.session_manual_provider_id)
            && let Some(first) = avail.first()
        {
            self.session_manual_provider_id = first.id.clone();
        }
        self.session_filter_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.refresh_native_sessions(cx);
        cx.notify();
    }

    pub fn refresh_native_sessions(&mut self, cx: &mut Context<Self>) {
        let (ws_cwd, mounted, root_dir) = self
            .active_workspace_ctx_paths()
            .unwrap_or_else(|| (PathBuf::new(), Vec::new(), PathBuf::new()));
        self.sessions_loading = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let list = cx
                .background_executor()
                .spawn(async move { discover_native_sessions(&ws_cwd, &mounted, &root_dir) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.sessions_loading = false;
                app.discovered_sessions = list;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn import_native_session(
        &mut self,
        provider_id: String,
        session_id: String,
        initial_title: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let sid = session_id.trim().to_string();
        if sid.is_empty() {
            self.set_notice(true, "请输入有效会话 ID", cx);
            return;
        }
        let existing = self.hub.workspace_terminals(ws_id);
        if let Some(already) = existing.iter().find(|t| {
            t.is_alive() && t.provider_id == provider_id && t.session_id().as_deref() == Some(&sid)
        }) {
            self.show_sessions_modal = false;
            self.activate_workspace_terminal(ws_id, Some(already.agent_name.clone()));
            let fh = self.ensure_terminal_focus_handle(ws_id, &already.agent_name, cx);
            fh.focus(window, cx);
            self.set_notice(false, "该会话已在当前工作区运行，已为您切换定位", cx);
            cx.notify();
            return;
        }
        let all_ws_ids = self.all_workspace_ids();
        for other_ws in &all_ws_ids {
            if *other_ws == ws_id {
                continue;
            }
            if let Some(already) = self.hub.workspace_terminals(*other_ws).into_iter().find(|t| {
                t.is_alive()
                    && t.provider_id == provider_id
                    && t.session_id().as_deref() == Some(&sid)
            }) {
                self.show_sessions_modal = false;
                if let Some(proj_id) = self
                    .store
                    .lock()
                    .ok()
                    .and_then(|s| s.get_workspace(*other_ws).map(|w| w.project_id))
                {
                    self.select_workspace(proj_id, *other_ws, cx);
                }
                self.activate_workspace_terminal(*other_ws, Some(already.agent_name.clone()));
                let fh = self.ensure_terminal_focus_handle(*other_ws, &already.agent_name, cx);
                fh.focus(window, cx);
                self.set_notice(false, "该会话已在其他工作区运行，已为您切换定位", cx);
                cx.notify();
                return;
            }
        }

        let Some(provider) = self.plugin_host.find_provider(&provider_id) else {
            self.set_notice(true, format!("未配置 CLI Provider: {provider_id}"), cx);
            return;
        };

        let mut idx = 1usize;
        let agent_name = loop {
            let candidate = format!("{provider_id}-s{idx}");
            if !existing
                .iter()
                .any(|t| t.agent_name == candidate && t.is_alive())
            {
                break candidate;
            }
            idx += 1;
        };

        match self.hub.spawn_terminal_full(
            ws_id,
            agent_name,
            "worker".to_string(),
            &provider,
            false,
            Some(sid.clone()),
            120,
            36,
        ) {
            Ok(term) => {
                if let Some(title) = initial_title.clone().filter(|t| !t.trim().is_empty()) {
                    term.set_session_title(Some(title));
                }
                self.hub
                    .purge_session_everywhere_except(&all_ws_ids, ws_id, &provider_id, &sid);
                self.hub.upsert_workspace_session(
                    ws_id,
                    WorkspaceSessionRecord {
                        provider_id: provider_id.clone(),
                        session_id: sid.clone(),
                        title: term.session_title().unwrap_or_default(),
                        custom_title: term.custom_title(),
                        auto_titled: term.auto_titled(),
                        cwd: Some(term.cwd.clone()),
                        updated_at: std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0),
                    },
                );
                self.rail_sessions_cache_hash = 0;
                self.show_sessions_modal = false;
                self.activate_workspace_terminal(ws_id, Some(term.agent_name.clone()));
                let fh = self.ensure_terminal_focus_handle(ws_id, &term.agent_name, cx);
                fh.focus(window, cx);
                let short: String = sid.chars().take(8).collect();
                self.set_notice(false, format!("已导入 {} 会话 ({short})", provider.name), cx);
                cx.notify();
            }
            Err(e) => self.set_notice(true, format!("导入会话失败: {e:#}"), cx),
        }
    }

    pub fn import_manual_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sid = self
            .session_manual_id_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let pid = self.session_manual_provider_id.clone();
        if sid.is_empty() {
            self.set_notice(true, "请输入原生会话 ID", cx);
            return;
        }
        self.session_manual_id_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.import_native_session(pid, sid, None, window, cx);
    }

    pub fn request_delete_native_session(
        &mut self,
        provider_id: String,
        session_id: String,
        title: String,
        cx: &mut Context<Self>,
    ) {
        self.pending_delete_session = Some((provider_id, session_id, title));
        cx.notify();
    }

    pub fn all_workspace_ids(&self) -> Vec<WorkspaceId> {
        self.store
            .lock()
            .map(|s| s.registry.workspaces.iter().map(|w| w.id).collect())
            .unwrap_or_default()
    }

    pub fn confirm_delete_native_session(&mut self, cx: &mut Context<Self>) {
        let Some((provider_id, session_id, _)) = self.pending_delete_session.take() else {
            return;
        };
        self.rail_sessions_scan_gen = self.rail_sessions_scan_gen.wrapping_add(1);
        let all_ws_ids = self.all_workspace_ids();
        let del_res = delete_native_session(&provider_id, &session_id);
        if del_res.is_ok() || !native_session_exists(&provider_id, &session_id) {
            self.discovered_sessions
                .retain(|s| !(s.provider_id == provider_id && s.session_id == session_id));
            self.rail_sessions_cache_hash = 0;
            self.hub
                .remove_workspace_session_everywhere(&all_ws_ids, &provider_id, &session_id);
            self.refresh_rail_native_sessions(cx);
            let msg = match del_res {
                Ok(false) => "已从 Arbiter 移除记录（该 Agent 暂不支持删除原生记录）",
                _ => "已清理原生会话记录",
            };
            self.set_notice(false, msg, cx);
            cx.notify();
        } else if let Err(e) = del_res {
            self.set_notice(true, format!("删除原生会话失败: {e:#}"), cx);
            cx.notify();
        }
    }

    pub fn is_ws_sessions_expanded(&self, ws_id: WorkspaceId) -> bool {
        self.rail_sessions_expanded
            .get(&ws_id)
            .copied()
            .unwrap_or_else(|| self.active_workspace_id == Some(ws_id))
    }

    pub fn toggle_ws_sessions_expanded(&mut self, ws_id: WorkspaceId, cx: &mut Context<Self>) {
        let next = !self.is_ws_sessions_expanded(ws_id);
        self.rail_sessions_expanded.insert(ws_id, next);
        cx.notify();
    }

    pub fn toggle_rail_sessions_show_all(&mut self, ws_id: WorkspaceId, cx: &mut Context<Self>) {
        if !self.rail_sessions_show_all.remove(&ws_id) {
            self.rail_sessions_show_all.insert(ws_id);
        }
        cx.notify();
    }

    /// 手动刷新加载左侧边栏会话列表（强制失效缓存并在完成后给出状态提示）
    pub fn refresh_rail_native_sessions_manual(&mut self, cx: &mut Context<Self>) {
        self.rail_sessions_manual_notice = true;
        self.rail_sessions_cache_hash = 0;
        self.refresh_rail_native_sessions(cx);
        cx.notify();
    }

    /// 启动一次性幂等迁移：清洗跨空间重复认领并将存量原生会话归入最匹配工作空间（标记 ~/.arbiter/sessions_v2_migrated）
    pub fn migrate_native_sessions_to_workspaces_once(&mut self, cx: &mut Context<Self>) {
        let marker = arbiter_home().join("sessions_v2_migrated");
        if marker.exists() {
            self.refresh_rail_native_sessions(cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            let native_list = cx
                .background_executor()
                .spawn(async move { discover_native_sessions(Path::new(""), &[], Path::new("")) })
                .await;
            let _ = this.update(cx, |app, cx| {
                struct MigSlot {
                    proj_id: ProjectId,
                    ws_id: WorkspaceId,
                    root_dir: PathBuf,
                    container_dir: PathBuf,
                    cwd: PathBuf,
                    mounted: Vec<PathBuf>,
                    is_physical: bool,
                    accepts_unclaimed: bool,
                    excluded_roots: Vec<PathBuf>,
                }

                let projects = app.projects();
                let mut slots: Vec<MigSlot> = Vec::new();
                for p in &projects {
                    for w in app.workspaces_for_project(p.id) {
                        let (cwd, mounted, _) = Self::workspace_effective_paths(p, &w);
                        let container_dir = w.effective_dir(p).to_path_buf();
                        let is_physical = matches!(w.kind, WorkspaceKind::Physical { .. });
                        let accepts_unclaimed = is_physical || w.is_default_virtual();
                        slots.push(MigSlot {
                            proj_id: p.id,
                            ws_id: w.id,
                            root_dir: p.root_path.clone(),
                            container_dir,
                            cwd,
                            mounted,
                            is_physical,
                            accepts_unclaimed,
                            excluded_roots: Vec::new(),
                        });
                    }
                }
                let project_roots: Vec<PathBuf> =
                    projects.iter().map(|p| p.root_path.clone()).collect();
                let physical_dirs: Vec<(ProjectId, WorkspaceId, PathBuf, Vec<PathBuf>)> = slots
                    .iter()
                    .filter(|s| s.is_physical)
                    .map(|s| {
                        (
                            s.proj_id,
                            s.ws_id,
                            s.container_dir.clone(),
                            s.mounted.clone(),
                        )
                    })
                    .collect();
                for slot in &mut slots {
                    for pr in &project_roots {
                        if *pr != slot.root_dir && pr.starts_with(&slot.root_dir) {
                            slot.excluded_roots.push(pr.clone());
                        }
                    }
                    for (pid, wid, cdir, mlist) in &physical_dirs {
                        if *wid != slot.ws_id
                            && (*pid == slot.proj_id || cdir.starts_with(&slot.root_dir))
                        {
                            if *cdir != slot.root_dir {
                                slot.excluded_roots.push(cdir.clone());
                            }
                            for m in mlist {
                                if *m != slot.root_dir {
                                    slot.excluded_roots.push(m.clone());
                                }
                            }
                        }
                    }
                }
                // 物理工作空间排在最前面作为冲突消解优先级
                slots.sort_by_key(|s| !s.is_physical);

                let native_map: HashMap<(String, String), &NativeCliSession> = native_list
                    .iter()
                    .map(|s| ((s.provider_id.clone(), s.session_id.clone()), s))
                    .collect();

                let best_slot_for = |s: &NativeCliSession| -> Option<WorkspaceId> {
                    let mut best: Option<(usize, WorkspaceId)> = None;
                    for slot in &slots {
                        if !slot.accepts_unclaimed {
                            continue;
                        }
                        if let Some(score) = workspace_session_match_score(
                            s,
                            &slot.container_dir,
                            &slot.cwd,
                            &slot.mounted,
                            &slot.root_dir,
                            &slot.excluded_roots,
                        ) && best.is_none_or(|(b_score, _)| score > b_score)
                        {
                            best = Some((score, slot.ws_id));
                        }
                    }
                    best.map(|(_, wid)| wid)
                };

                // 1. 收集运行中终端归属并清理 shell 遗留与跨空间重复的 sessions.json
                let mut live_owners: HashMap<(String, String), WorkspaceId> = HashMap::new();
                let mut existing_claims: HashMap<(String, String), Vec<WorkspaceId>> =
                    HashMap::new();
                for slot in &slots {
                    for t in app.hub.workspace_terminals(slot.ws_id) {
                        if t.provider_id != "shell"
                            && let Some(sid) = t.session_id()
                        {
                            live_owners.insert((t.provider_id.clone(), sid), slot.ws_id);
                        }
                    }
                    for rec in app.hub.workspace_session_records(slot.ws_id) {
                        if rec.provider_id == "shell" {
                            app.hub.remove_workspace_session(
                                slot.ws_id,
                                &rec.provider_id,
                                &rec.session_id,
                            );
                            continue;
                        }
                        existing_claims
                            .entry((rec.provider_id, rec.session_id))
                            .or_default()
                            .push(slot.ws_id);
                    }
                }

                let mut final_claimed: HashSet<(String, String)> = HashSet::new();
                for (key, owners) in existing_claims {
                    let keep_ws = live_owners
                        .get(&key)
                        .copied()
                        .or_else(|| {
                            native_map
                                .get(&key)
                                .and_then(|n| best_slot_for(n))
                                .filter(|best| owners.contains(best))
                        })
                        .unwrap_or(owners[0]);
                    for &ws in &owners {
                        if ws != keep_ws {
                            app.hub.purge_misplaced_saved_terminal(ws, &key.0, &key.1);
                        }
                    }
                    final_claimed.insert(key);
                }

                // 2. 为尚未认领的存量原生会话按路径评分分配唯一初始归属工作空间
                for s in &native_list {
                    if s.provider_id == "shell" {
                        continue;
                    }
                    let key = (s.provider_id.clone(), s.session_id.clone());
                    if live_owners.contains_key(&key) || final_claimed.contains(&key) {
                        continue;
                    }
                    if let Some(best_ws) = best_slot_for(s) {
                        final_claimed.insert(key);
                        app.hub.upsert_workspace_session(
                            best_ws,
                            WorkspaceSessionRecord {
                                provider_id: s.provider_id.clone(),
                                session_id: s.session_id.clone(),
                                title: s.title.clone(),
                                custom_title: None,
                                auto_titled: false,
                                cwd: s.cwd.clone(),
                                updated_at: s.sort_ts,
                            },
                        );
                    }
                }

                let _ = fs::create_dir_all(arbiter_home());
                let _ = fs::write(&marker, "v2\n");
                app.rail_sessions_cache_hash = 0;
                app.refresh_rail_native_sessions(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 轻量同步左侧边栏已认领会话的存在性与原生标题（不进行全盘跨工作空间自动归属扫描）
    pub fn refresh_rail_native_sessions(&mut self, cx: &mut Context<Self>) {
        if self.rail_sessions_scanning {
            self.rail_sessions_pending_refresh = true;
            return;
        }
        self.rail_sessions_scanning = true;
        let scan_gen = self.rail_sessions_scan_gen;

        let all_ws_ids = self.all_workspace_ids();
        let mut live_keys: HashSet<(String, String)> = HashSet::new();
        for ws_id in &all_ws_ids {
            for t in self.hub.workspace_terminals(*ws_id) {
                if t.provider_id != "shell"
                    && let Some(sid) = t.session_id()
                {
                    live_keys.insert((t.provider_id.clone(), sid));
                }
            }
        }
        struct SyncTarget {
            ws_id: WorkspaceId,
            provider_id: String,
            session_id: String,
            title: String,
            has_custom: bool,
            auto_titled: bool,
            cwd: Option<PathBuf>,
        }
        let mut sync_targets: Vec<SyncTarget> = Vec::new();
        for ws_id in all_ws_ids {
            for rec in self.hub.workspace_session_records(ws_id) {
                if rec.provider_id != "shell"
                    && !live_keys.contains(&(rec.provider_id.clone(), rec.session_id.clone()))
                {
                    sync_targets.push(SyncTarget {
                        ws_id,
                        provider_id: rec.provider_id,
                        session_id: rec.session_id,
                        title: rec.title,
                        has_custom: rec.custom_title.is_some(),
                        auto_titled: rec.auto_titled,
                        cwd: rec.cwd,
                    });
                }
            }
        }

        cx.spawn(async move |this, cx| {
            let (stale_records, title_updates) = cx
                .background_executor()
                .spawn(async move {
                    let mut stale: Vec<(WorkspaceId, String, String)> = Vec::new();
                    let mut titles: Vec<(WorkspaceId, String, String, String)> = Vec::new();
                    for item in sync_targets {
                        if !native_session_exists(&item.provider_id, &item.session_id) {
                            stale.push((item.ws_id, item.provider_id, item.session_id));
                        } else if !item.has_custom
                            && !item.auto_titled
                            && let Some(new_t) = query_session_title(
                                &item.provider_id,
                                &item.session_id,
                                item.cwd.as_deref(),
                            )
                            && new_t.trim() != item.title.trim()
                        {
                            titles.push((item.ws_id, item.provider_id, item.session_id, new_t));
                        }
                    }
                    (stale, titles)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.rail_sessions_scanning = false;
                if scan_gen != app.rail_sessions_scan_gen {
                    app.rail_sessions_pending_refresh = false;
                    app.refresh_rail_native_sessions(cx);
                    cx.notify();
                    return;
                }
                let mut live_keys_now: HashSet<(String, String)> = HashSet::new();
                for ws_id in app.all_workspace_ids() {
                    for t in app.hub.workspace_terminals(ws_id) {
                        if t.provider_id != "shell"
                            && let Some(sid) = t.session_id()
                        {
                            live_keys_now.insert((t.provider_id.clone(), sid));
                        }
                    }
                }
                for (ws_id, pid, sid) in stale_records {
                    if !live_keys_now.contains(&(pid.clone(), sid.clone())) {
                        app.hub.remove_workspace_session(ws_id, &pid, &sid);
                    }
                }
                for (ws_id, pid, sid, new_title) in title_updates {
                    app.hub
                        .update_workspace_session_title(ws_id, &pid, &sid, &new_title);
                }
                app.rail_sessions_cache_hash = 0;
                if std::mem::take(&mut app.rail_sessions_pending_refresh) {
                    app.refresh_rail_native_sessions(cx);
                } else if std::mem::take(&mut app.rail_sessions_manual_notice) {
                    app.set_notice(false, "已刷新加载会话列表", cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn workspace_effective_paths(
        proj: &RootProject,
        ws: &Workspace,
    ) -> (PathBuf, Vec<PathBuf>, Vec<PathBuf>) {
        let mounted: Vec<PathBuf> = ws
            .worktree_spec()
            .map(|s| {
                s.mounted_repos
                    .iter()
                    .map(|r| r.worktree_path.clone())
                    .collect()
            })
            .unwrap_or_default();
        let cwd = match mounted.as_slice() {
            [single] => single.clone(),
            _ => ws.effective_dir(proj).to_path_buf(),
        };
        let extra_dirs = if cwd != proj.root_path {
            vec![proj.root_path.clone()]
        } else {
            Vec::new()
        };
        (cwd, mounted, extra_dirs)
    }

    /// 基于全局状态指纹单次预计算并缓存全部工作空间的侧边栏会话树（严格按各工作空间私有认领渲染）
    pub fn ensure_rail_sessions_cached(&mut self, projects: &[RootProject]) {
        struct WsSlot {
            proj_id: ProjectId,
            ws_id: WorkspaceId,
            cwd: PathBuf,
            extra_dirs: Vec<PathBuf>,
            live_terms: Vec<Arc<arbiter_swarm::ManagedTerminal>>,
            records: Vec<WorkspaceSessionRecord>,
        }

        let mut hasher = DefaultHasher::new();
        let mut raw_slots: Vec<WsSlot> = Vec::new();

        projects.len().hash(&mut hasher);
        for p in projects {
            p.id.hash(&mut hasher);
            p.root_path.hash(&mut hasher);
            let p_wss = self.workspaces_for_project(p.id);
            p_wss.len().hash(&mut hasher);
            for w in p_wss {
                w.id.hash(&mut hasher);
                w.name.hash(&mut hasher);
                let (cwd, _, extra_dirs) = Self::workspace_effective_paths(p, &w);
                let live_terms = self.hub.workspace_terminals(w.id);
                let records = self.hub.workspace_session_records(w.id);

                cwd.hash(&mut hasher);
                extra_dirs.hash(&mut hasher);

                live_terms.len().hash(&mut hasher);
                for t in &live_terms {
                    t.agent_name.hash(&mut hasher);
                    (t.agent_state() as u8).hash(&mut hasher);
                    t.display_title().hash(&mut hasher);
                    t.session_id().hash(&mut hasher);
                    t.custom_title().is_some().hash(&mut hasher);
                }

                records.len().hash(&mut hasher);
                for r in &records {
                    r.provider_id.hash(&mut hasher);
                    r.session_id.hash(&mut hasher);
                    r.title.hash(&mut hasher);
                    r.custom_title.hash(&mut hasher);
                    r.updated_at.hash(&mut hasher);
                }

                raw_slots.push(WsSlot {
                    proj_id: p.id,
                    ws_id: w.id,
                    cwd,
                    extra_dirs,
                    live_terms,
                    records,
                });
            }
        }

        let mut hash = hasher.finish();
        if hash == 0 {
            hash = 1;
        }
        if hash == self.rail_sessions_cache_hash {
            return;
        }

        let mut live_owners: HashMap<(String, String), WorkspaceId> = HashMap::new();
        for slot in &raw_slots {
            for term in &slot.live_terms {
                if term.provider_id != "shell"
                    && let Some(sid) = term.session_id()
                {
                    live_owners.insert((term.provider_id.clone(), sid), slot.ws_id);
                }
            }
        }

        let mut entries_map: HashMap<WorkspaceId, Vec<RailSessionEntry>> =
            HashMap::with_capacity(raw_slots.len());

        for slot in &raw_slots {
            let mut entries = Vec::new();
            let mut seen_sids = HashSet::new();

            // 1. 当前工作空间运行时终端
            for term in &slot.live_terms {
                let sid_opt = term.session_id();
                if let Some(ref sid) = sid_opt
                    && term.provider_id != "shell"
                {
                    seen_sids.insert((term.provider_id.clone(), sid.clone()));
                }
                let pname = self
                    .plugin_host
                    .find_provider(&term.provider_id)
                    .map(|p| p.name)
                    .unwrap_or_else(|| term.provider_id.clone());
                entries.push(RailSessionEntry {
                    project_id: slot.proj_id,
                    ws_id: slot.ws_id,
                    provider_id: term.provider_id.clone(),
                    provider_name: pname,
                    session_id: sid_opt,
                    live_agent_name: Some(term.agent_name.clone()),
                    live_state: Some(term.agent_state()),
                    has_custom_title: term.custom_title().is_some(),
                    title: term.display_title(),
                    cwd: term.cwd.clone(),
                    extra_dirs: slot.extra_dirs.clone(),
                    sort_ts: u64::MAX / 2 + term.spawned_unix,
                });
            }

            // 2. 该工作空间私有 sessions.json 认领的非 shell 历史会话
            for rec in &slot.records {
                if rec.provider_id == "shell" {
                    continue;
                }
                let key = (rec.provider_id.clone(), rec.session_id.clone());
                if live_owners
                    .get(&key)
                    .is_some_and(|&owner| owner != slot.ws_id)
                {
                    continue;
                }
                if !seen_sids.insert(key) {
                    continue;
                }
                let title = rec
                    .custom_title
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| (!rec.title.trim().is_empty()).then(|| rec.title.clone()))
                    .unwrap_or_else(|| rec.session_id.chars().take(8).collect());
                let pname = self
                    .plugin_host
                    .find_provider(&rec.provider_id)
                    .map(|p| p.name)
                    .unwrap_or_else(|| rec.provider_id.clone());
                let cwd = rec.cwd.clone().unwrap_or_else(|| slot.cwd.clone());
                entries.push(RailSessionEntry {
                    project_id: slot.proj_id,
                    ws_id: slot.ws_id,
                    provider_id: rec.provider_id.clone(),
                    provider_name: pname,
                    session_id: Some(rec.session_id.clone()),
                    live_agent_name: None,
                    live_state: None,
                    has_custom_title: rec.custom_title.is_some(),
                    title,
                    cwd,
                    extra_dirs: slot.extra_dirs.clone(),
                    sort_ts: rec.updated_at,
                });
            }

            entries.sort_by(|a, b| {
                let a_live = a.live_agent_name.is_some();
                let b_live = b.live_agent_name.is_some();
                b_live.cmp(&a_live).then_with(|| b.sort_ts.cmp(&a.sort_ts))
            });
            entries_map.insert(slot.ws_id, entries);
        }

        self.rail_sessions_cache = entries_map;
        self.rail_sessions_cache_hash = hash;
    }

    pub fn cached_rail_sessions_for_workspace(&self, ws_id: WorkspaceId) -> &[RailSessionEntry] {
        self.rail_sessions_cache
            .get(&ws_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// 左侧栏点击会话：切换至所属工作空间并激活终端，或恢复历史会话
    pub fn open_or_focus_rail_session(
        &mut self,
        entry: &RailSessionEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_workspace_id != Some(entry.ws_id) {
            self.select_workspace(entry.project_id, entry.ws_id, cx);
        }
        if matches!(self.active_tab, MainTab::Code | MainTab::Diff) {
            self.code_terminal_open = true;
        } else if !matches!(self.active_tab, MainTab::Swarm) {
            self.switch_main_tab(MainTab::Swarm, false, cx);
        }

        if let Some(agent_name) = &entry.live_agent_name {
            if entry.live_state == Some(AgentState::Exited) {
                self.restart_exited_terminal(entry.ws_id, agent_name.clone(), window, cx);
                return;
            }
            self.activate_workspace_terminal(entry.ws_id, Some(agent_name.clone()));
            let fh = self.ensure_terminal_focus_handle(entry.ws_id, agent_name, cx);
            fh.focus(window, cx);
            cx.notify();
            return;
        }

        if let Some(sid) = &entry.session_id {
            self.import_native_session(
                entry.provider_id.clone(),
                sid.clone(),
                Some(entry.title.clone()),
                window,
                cx,
            );
        }
    }

    pub fn open_rename_rail_session(
        &mut self,
        entry: &RailSessionEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(agent_name) = &entry.live_agent_name {
            self.open_rename_modal(
                RenameTarget::Terminal {
                    ws_id: entry.ws_id,
                    agent_name: agent_name.clone(),
                    current_title: entry.title.clone(),
                    has_custom: entry.has_custom_title,
                },
                window,
                cx,
            );
            return;
        }
        if let Some(sid) = &entry.session_id {
            self.open_rename_modal(
                RenameTarget::NativeSession {
                    provider_id: entry.provider_id.clone(),
                    session_id: sid.clone(),
                    cwd: Some(entry.cwd.clone()),
                    current_title: entry.title.clone(),
                    reopen_sessions_modal: false,
                },
                window,
                cx,
            );
        } else {
            self.set_notice(true, "当前会话暂不支持重命名", cx);
        }
    }

    fn resolve_rail_session_id(&self, entry: &RailSessionEntry) -> Option<String> {
        if let Some(sid) = entry.session_id.as_deref().filter(|s| !s.trim().is_empty()) {
            return Some(sid.to_string());
        }
        if let Some(agent_name) = &entry.live_agent_name {
            return self
                .hub
                .detect_terminal_session_now(entry.ws_id, agent_name);
        }
        None
    }

    pub fn copy_rail_session_id(&mut self, entry: &RailSessionEntry, cx: &mut Context<Self>) {
        if entry.provider_id == "shell" {
            self.set_notice(true, "普通 Shell 终端无 AI 会话 ID", cx);
            return;
        }
        let Some(sid) = self.resolve_rail_session_id(entry) else {
            self.set_notice(
                true,
                "当前会话尚未生成底层会话 ID，请先与 Agent 对话后再试",
                cx,
            );
            return;
        };
        let short: String = sid.chars().take(8).collect();
        self.copy_text_to_clipboard(sid, &format!("会话 ID ({short})"), cx);
    }

    pub fn copy_rail_session_resume_cmd(
        &mut self,
        entry: &RailSessionEntry,
        cx: &mut Context<Self>,
    ) {
        if entry.provider_id == "shell" {
            let cmd = format!(
                "cd '{}'",
                entry.cwd.to_string_lossy().replace('\'', "'\\''")
            );
            self.copy_text_to_clipboard(cmd, "终端进入目录命令", cx);
            return;
        }
        let Some(sid) = self.resolve_rail_session_id(entry) else {
            self.set_notice(
                true,
                "当前会话尚未生成底层会话 ID，请先与 Agent 对话后再试",
                cx,
            );
            return;
        };
        let Some(provider) = self.plugin_host.find_provider(&entry.provider_id) else {
            self.set_notice(
                true,
                format!("未找到 CLI Provider: {}", entry.provider_id),
                cx,
            );
            return;
        };
        let cmd = build_terminal_resume_shell_cmd(&provider, &entry.cwd, &entry.extra_dirs, &sid);
        self.copy_text_to_clipboard(cmd, "终端一键打开命令", cx);
    }

    pub fn toggle_rail_multiselect_mode(
        &mut self,
        ws_id: WorkspaceId,
        initial_key: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.rail_multiselect_ws == Some(ws_id) && initial_key.is_none() {
            self.exit_rail_multiselect(cx);
            return;
        }
        self.rail_multiselect_ws = Some(ws_id);
        self.rail_selected_keys.clear();
        self.rail_select_anchor = None;
        self.rail_sessions_expanded.insert(ws_id, true);
        if let Some(k) = initial_key {
            self.rail_selected_keys.insert(k);
        }
        cx.notify();
    }

    pub fn exit_rail_multiselect(&mut self, cx: &mut Context<Self>) {
        self.rail_multiselect_ws = None;
        self.rail_selected_keys.clear();
        self.rail_select_anchor = None;
        cx.notify();
    }

    pub fn handle_rail_session_click(
        &mut self,
        entry: &RailSessionEntry,
        idx: usize,
        modifiers: Modifiers,
        clicks: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = entry.selection_key();
        let multi_active = self.rail_multiselect_ws == Some(entry.ws_id);
        let toggle_mod = if cfg!(target_os = "macos") {
            modifiers.platform
        } else {
            modifiers.control
        };

        if modifiers.shift {
            self.rail_multiselect_ws = Some(entry.ws_id);
            let range_keys: Vec<String> = {
                let sessions = self.cached_rail_sessions_for_workspace(entry.ws_id);
                let start = self
                    .rail_select_anchor
                    .and_then(|(w, a)| (w == entry.ws_id).then_some(a))
                    .unwrap_or(idx)
                    .min(sessions.len().saturating_sub(1));
                let end = idx.min(sessions.len().saturating_sub(1));
                let (lo, hi) = if start <= end {
                    (start, end)
                } else {
                    (end, start)
                };
                if sessions.is_empty() {
                    Vec::new()
                } else {
                    sessions[lo..=hi]
                        .iter()
                        .map(RailSessionEntry::selection_key)
                        .collect()
                }
            };
            for k in range_keys {
                self.rail_selected_keys.insert(k);
            }
            self.rail_select_anchor = Some((entry.ws_id, idx));
            cx.notify();
            return;
        }

        if toggle_mod || multi_active {
            if self.rail_multiselect_ws != Some(entry.ws_id) {
                self.rail_multiselect_ws = Some(entry.ws_id);
                self.rail_selected_keys.clear();
            }
            if self.rail_selected_keys.contains(&key) {
                self.rail_selected_keys.remove(&key);
            } else {
                self.rail_selected_keys.insert(key);
            }
            self.rail_select_anchor = Some((entry.ws_id, idx));
            cx.notify();
            return;
        }

        if clicks >= 2 {
            self.open_rename_rail_session(entry, window, cx);
        } else {
            self.open_or_focus_rail_session(entry, window, cx);
        }
    }

    pub fn toggle_select_all_rail_sessions(&mut self, ws_id: WorkspaceId, cx: &mut Context<Self>) {
        self.rail_multiselect_ws = Some(ws_id);
        let keys: Vec<String> = self
            .cached_rail_sessions_for_workspace(ws_id)
            .iter()
            .map(RailSessionEntry::selection_key)
            .collect();
        let all_selected =
            !keys.is_empty() && keys.iter().all(|k| self.rail_selected_keys.contains(k));
        if all_selected {
            for k in &keys {
                self.rail_selected_keys.remove(k);
            }
        } else {
            for k in keys {
                self.rail_selected_keys.insert(k);
            }
        }
        cx.notify();
    }

    pub fn request_delete_rail_session(&mut self, entry: RailSessionEntry, cx: &mut Context<Self>) {
        self.close_all_modals();
        self.pending_rail_delete_sessions = vec![entry];
        cx.notify();
    }

    pub fn request_batch_delete_rail_sessions(
        &mut self,
        ws_id: WorkspaceId,
        cx: &mut Context<Self>,
    ) {
        let targets: Vec<RailSessionEntry> = self
            .cached_rail_sessions_for_workspace(ws_id)
            .iter()
            .filter(|e| self.rail_selected_keys.contains(&e.selection_key()))
            .cloned()
            .collect();
        if targets.is_empty() {
            self.set_notice(true, "请先勾选要删除的会话", cx);
            return;
        }
        self.close_all_modals();
        self.pending_rail_delete_sessions = targets;
        cx.notify();
    }

    pub fn confirm_delete_rail_sessions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let targets = std::mem::take(&mut self.pending_rail_delete_sessions);
        if targets.is_empty() {
            return;
        }
        self.rail_sessions_scan_gen = self.rail_sessions_scan_gen.wrapping_add(1);
        let all_ws_ids = self.all_workspace_ids();
        let total = targets.len();
        let mut ok_count = 0usize;
        let mut fail_count = 0usize;
        let mut unsupported_native = false;
        let mut last_err: Option<String> = None;

        for entry in &targets {
            let mut closed_live = false;
            if let Some(agent_name) = &entry.live_agent_name {
                self.close_terminal(entry.ws_id, agent_name.clone(), window, cx);
                closed_live = true;
            }
            if let Some(sid) = &entry.session_id {
                let mut del_res = delete_native_session(&entry.provider_id, sid);
                if closed_live
                    && let Err(ref e) = del_res
                    && e.to_string().contains("正在其他进程中打开")
                {
                    for _ in 0..5 {
                        std::thread::sleep(Duration::from_millis(120));
                        del_res = delete_native_session(&entry.provider_id, sid);
                        if del_res.is_ok()
                            || !del_res
                                .as_ref()
                                .err()
                                .is_some_and(|err| err.to_string().contains("正在其他进程中打开"))
                        {
                            break;
                        }
                    }
                }
                if del_res.is_ok() || !native_session_exists(&entry.provider_id, sid) {
                    if matches!(del_res, Ok(false)) {
                        unsupported_native = true;
                    }
                    self.hub
                        .remove_workspace_session_everywhere(&all_ws_ids, &entry.provider_id, sid);
                    self.discovered_sessions.retain(|s| {
                        !(s.provider_id == entry.provider_id && s.session_id == *sid)
                    });
                    ok_count += 1;
                } else if let Err(e) = del_res {
                    fail_count += 1;
                    last_err = Some(e.to_string());
                }
            } else {
                ok_count += 1;
            }
        }

        self.rail_sessions_cache_hash = 0;
        self.rail_selected_keys.clear();
        self.rail_multiselect_ws = None;
        self.rail_select_anchor = None;

        if total == 1 {
            let entry = &targets[0];
            if entry.session_id.is_some() {
                if let Some(err) = last_err {
                    self.set_notice(true, format!("删除会话「{}」失败: {err}", entry.title), cx);
                } else if unsupported_native {
                    self.set_notice(
                        false,
                        format!(
                            "已从 Arbiter 移除「{}」（该 Agent 暂不支持删除原生记录）",
                            entry.title
                        ),
                        cx,
                    );
                } else {
                    self.set_notice(false, format!("已删除会话「{}」", entry.title), cx);
                }
            } else {
                self.set_notice(false, format!("已关闭会话「{}」", entry.title), cx);
            }
        } else if fail_count > 0 {
            let err_suffix = last_err.map(|e| format!(": {e}")).unwrap_or_default();
            self.set_notice(
                true,
                format!("已删除 {ok_count}/{total} 个会话，{fail_count} 个删除失败{err_suffix}"),
                cx,
            );
        } else {
            self.set_notice(false, format!("已批量删除 {ok_count} 个会话"), cx);
        }
        if ok_count > 0 {
            self.refresh_rail_native_sessions(cx);
        }
        cx.notify();
    }

    /// 将侧边栏会话（运行中终端或历史会话）拖拽移动到同项目的目标虚拟工作空间
    pub fn move_rail_session_to_workspace(
        &mut self,
        entry: RailSessionEntry,
        target_ws_id: WorkspaceId,
        cx: &mut Context<Self>,
    ) {
        if entry.ws_id == target_ws_id {
            return;
        }
        let target_ws = self
            .store
            .lock()
            .ok()
            .and_then(|s| s.get_workspace(target_ws_id).cloned());
        let Some(target_ws) = target_ws else {
            return;
        };
        if target_ws.project_id != entry.project_id
            || !matches!(target_ws.kind, WorkspaceKind::Virtual)
        {
            self.set_notice(true, "仅支持将会话移动到同一项目下的虚拟工作空间", cx);
            return;
        }

        if let Some(agent_name) = &entry.live_agent_name {
            if let Err(e) =
                self.hub
                    .move_terminal_to_workspace(entry.ws_id, target_ws_id, agent_name)
            {
                self.set_notice(true, format!("移动终端失败: {e:#}"), cx);
                return;
            }
            if let Some(fh) = self
                .terminal_focus_handles
                .remove(&(entry.ws_id, agent_name.clone()))
            {
                self.terminal_focus_handles
                    .insert((target_ws_id, agent_name.clone()), fh);
            }
            if let Some(tv) = self
                .terminal_views
                .remove(&(entry.ws_id, agent_name.clone()))
            {
                self.terminal_views
                    .insert((target_ws_id, agent_name.clone()), tv);
            }
            if self.active_workspace_id == Some(entry.ws_id)
                && self.active_terminal.as_deref() == Some(agent_name.as_str())
            {
                self.active_terminal = self
                    .hub
                    .workspace_terminals(entry.ws_id)
                    .first()
                    .map(|t| t.agent_name.clone());
            }
        }

        if let Some(sid) = &entry.session_id
            && entry.provider_id != "shell"
        {
            for w in self.workspaces_for_project(entry.project_id) {
                if w.id != target_ws_id {
                    self.hub
                        .remove_workspace_session(w.id, &entry.provider_id, sid);
                }
            }
            let updated_at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
                .max(entry.sort_ts.min(u64::MAX / 2));
            self.hub.upsert_workspace_session(
                target_ws_id,
                WorkspaceSessionRecord {
                    provider_id: entry.provider_id.clone(),
                    session_id: sid.clone(),
                    title: entry.title.clone(),
                    custom_title: entry.has_custom_title.then(|| entry.title.clone()),
                    auto_titled: false,
                    cwd: Some(entry.cwd.clone()),
                    updated_at,
                },
            );
        }

        self.rail_sessions_expanded.insert(target_ws_id, true);
        self.rail_sessions_cache_hash = 0;
        self.set_notice(
            false,
            format!("已将会话「{}」移动至「{}」", entry.title, target_ws.name),
            cx,
        );
        cx.notify();
    }

    /// 打开右侧 Spec 速览抽屉
    pub fn open_openspec_drawer(&mut self, cx: &mut Context<Self>) {
        self.show_timeline = true;
        self.refresh_openspec_snapshot(cx);
        cx.notify();
    }

    /// 切换右侧 Spec 速览抽屉显隐
    pub fn toggle_openspec_drawer(&mut self, cx: &mut Context<Self>) {
        if self.show_timeline {
            self.show_timeline = false;
            cx.notify();
        } else {
            self.open_openspec_drawer(cx);
        }
    }

    pub fn refresh_openspec_snapshot(&mut self, cx: &mut Context<Self>) {
        self.refresh_openspec_snapshot_with_fetch(false, cx);
    }

    pub fn refresh_openspec_snapshot_with_fetch(
        &mut self,
        fetch_remote: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = self.active_workspace() else {
            self.openspec_snapshot = None;
            self.board_overview_changes.clear();
            return;
        };
        let spec_hub_path = self
            .active_project()
            .and_then(|p| p.spec_hub.map(|h| h.path));
        let is_worktree = ws.is_worktree();
        let primary_repo_path = ws.worktree_spec().and_then(|spec| {
            let pname = spec.resolved_primary_repo()?;
            spec.mounted_repos
                .iter()
                .find(|r| !r.is_spec_hub && r.repo_name == pname)
                .map(|r| r.worktree_path.clone())
        });
        let Some((ws_cwd, mounted, root_dir)) = self.active_workspace_ctx_paths() else {
            return;
        };
        let flow_cfg = self.hub.workspace_flow_config(ws.id);
        let pref_root = self
            .openspec_selected_root
            .clone()
            .or_else(|| flow_cfg.spec_root.clone());
        let raw_pref_change = self
            .openspec_selected_change
            .clone()
            .or_else(|| flow_cfg.active_change.clone());
        let allow_change = flow_cfg.mode != FlowMode::Scratch && raw_pref_change.is_some();
        let pref_change = if allow_change { raw_pref_change } else { None };
        let ws_name = if allow_change {
            ws.name.clone()
        } else {
            String::new()
        };
        let ws_id = ws.id;
        let biz_repo_paths: Vec<PathBuf> = ws
            .worktree_spec()
            .map(|s| {
                s.business_repos()
                    .into_iter()
                    .map(|r| r.worktree_path.clone())
                    .collect()
            })
            .unwrap_or_default();
        let spec_change_id = ws
            .worktree_spec()
            .and_then(|s| s.change_id.clone())
            .or_else(|| flow_cfg.change_id.clone());
        self.openspec_loading = true;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let (snap, stores, summaries, fp_opt, tasks_hash_opt) = cx
                .background_executor()
                .spawn(async move {
                    let stores = list_openspec_stores();
                    let mut snap = load_openspec_workspace_with_change_id(
                        &ws_cwd,
                        &mounted,
                        &root_dir,
                        spec_hub_path.as_deref(),
                        primary_repo_path.as_deref(),
                        is_worktree,
                        pref_root.as_deref(),
                        pref_change.as_deref(),
                        &ws_name,
                        spec_change_id.as_deref(),
                    );
                    for st in &stores {
                        if !snap.available_roots.contains(&st.path) {
                            snap.available_roots.push(st.path.clone());
                        }
                    }
                    snap.branch_changes = snap
                        .spec_root
                        .as_deref()
                        .map(|sr| {
                            scan_unmerged_branch_changes_for_root(sr, &snap.changes, fetch_remote)
                        })
                        .unwrap_or_default();
                    let summaries = snap
                        .spec_root
                        .as_deref()
                        .map(list_openspec_change_summaries)
                        .unwrap_or_default();
                    let (fp_opt, tasks_hash_opt) = if let (Some(sr), Some(chg)) =
                        (snap.spec_root.as_deref(), snap.selected_change.as_deref())
                    {
                        let extra_dirs = collect_subrepo_change_dirs(
                            sr,
                            chg,
                            &biz_repo_paths,
                            spec_change_id.as_deref(),
                        );
                        (
                            Some(compute_change_dir_fingerprint_multi(sr, chg, &extra_dirs)),
                            Some(hash_tasks_md_files(sr, chg, &extra_dirs)),
                        )
                    } else {
                        (None, None)
                    };
                    (snap, stores, summaries, fp_opt, tasks_hash_opt)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.active_workspace_id == Some(ws_id) {
                    app.openspec_loading = false;
                    app.openspec_stores = stores;
                    app.board_overview_changes = summaries;
                    let cfg = app.hub.workspace_flow_config(ws_id);
                    let mut snap = snap;
                    let has_active_change =
                        cfg.mode != FlowMode::Scratch && cfg.active_change.is_some();
                    if has_active_change {
                        app.openspec_selected_root = snap.spec_root.clone();
                        app.openspec_selected_change = snap.selected_change.clone();
                        if let Some(th) = tasks_hash_opt {
                            app.last_tasks_poll_hash.insert(ws_id, th);
                        }
                        let overlay = app.hub.flow_get_overlay(ws_id);
                        if let Some(ds) = app.board_dispatch_state.get_mut(&ws_id)
                            && let Some(phase) = ds.active_phase.as_deref()
                        {
                            let agent_exited = ds.target_agent.as_deref().is_some_and(|name| {
                                let terms = app.hub.workspace_terminals(ws_id);
                                terms
                                    .iter()
                                    .find(|t| t.agent_name == name)
                                    .is_none_or(|t| matches!(t.agent_state(), AgentState::Exited))
                            });
                            let finished = match phase {
                                "plan_bundle" => {
                                    snap.is_planning_complete && !overlay.design_sync_in_progress
                                }
                                "incremental_recompute" => !overlay.design_sync_in_progress,
                                "amend_explore" => false,
                                "critic" => agent_exited,
                                "design" | "specs" | "tasks" | "test-plan" | "overall-design" => {
                                    !overlay.design_sync_in_progress
                                        && snap.artifacts.iter().any(|a| {
                                            a.id == phase
                                                && a.status
                                                    == arbiter_plugin::OpenSpecArtifactStatus::Done
                                        })
                                }
                                other => snap.artifacts.iter().any(|a| {
                                    a.id == other
                                        && a.status == arbiter_plugin::OpenSpecArtifactStatus::Done
                                }),
                            };
                            if finished {
                                ds.active_phase = None;
                            }
                        }
                        let clear_apply = if let Some(ds) = app.board_apply_dispatch_state.get(&ws_id)
                            && ds.active_phase.as_deref() == Some("apply")
                        {
                            let terms = app.hub.workspace_terminals(ws_id);
                            let term_opt = ds
                                .target_agent
                                .as_deref()
                                .and_then(|name| terms.iter().find(|t| t.agent_name == name));
                            let agent_exited = ds.target_agent.is_some()
                                && term_opt
                                    .is_none_or(|t| matches!(t.agent_state(), AgentState::Exited));
                            let target_idle_or_exited = term_opt.is_none_or(|t| {
                                matches!(t.agent_state(), AgentState::Idle | AgentState::Exited)
                            });
                            agent_exited
                                || (!snap.tasks.is_empty()
                                    && snap.tasks.iter().all(|t| t.done)
                                    && target_idle_or_exited)
                        } else {
                            false
                        };
                        if clear_apply {
                            app.board_apply_dispatch_state.remove(&ws_id);
                        }
                        if let (Some(fp), Some(rep)) =
                            (fp_opt, app.board_validate_reports.get_mut(&ws_id))
                            && rep.fingerprint != fp
                        {
                            rep.stale = true;
                        }
                        app.hub.sync_and_get_flow_tasks(ws_id, Some(&snap.tasks));
                    } else {
                        snap.selected_change = None;
                        snap.artifacts.clear();
                        snap.tasks.clear();
                        snap.tasks_path = None;
                        snap.done_tasks = 0;
                        snap.total_tasks = 0;
                        snap.is_planning_complete = false;
                        app.openspec_selected_change = None;
                        if app.openspec_selected_root.is_none() {
                            app.openspec_selected_root = snap.spec_root.clone();
                        }
                    }
                    app.openspec_snapshot = Some(snap);
                    if has_active_change {
                        app.check_external_proposal_drift(false, cx);
                    } else {
                        app.external_proposal_drift = None;
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 获取当前工作区最近一次 OpenSpec 校验报告（含 stale 过期标志）
    pub fn active_validate_report(&self) -> Option<&ValidateReportState> {
        let ws_id = self.active_workspace_id?;
        self.board_validate_reports.get(&ws_id)
    }

    /// 获取当前工作区的轻量阶段派发状态（规划/探索/挑刺等）
    pub fn active_board_dispatch_state(&self) -> Option<&OpenSpecDispatchState> {
        let ws_id = self.active_workspace_id?;
        self.board_dispatch_state.get(&ws_id)
    }

    /// 获取当前工作区的并行开发派发状态（与规划/探索槽位解耦）
    pub fn active_board_apply_dispatch_state(&self) -> Option<&OpenSpecDispatchState> {
        let ws_id = self.active_workspace_id?;
        self.board_apply_dispatch_state.get(&ws_id)
    }

    /// 判断指定工作区是否存在活跃的并行开发（处于 `"apply"` 派发中或仍有非 `[人工验收]` 的 `Doing` 任务）
    pub fn has_active_parallel_dev(&self, ws_id: WorkspaceId) -> bool {
        if has_active_parallel_dev_state(self.board_apply_dispatch_state.get(&ws_id), &[]) {
            return true;
        }
        let tasks = self.active_flow_tasks(ws_id);
        has_active_parallel_dev_state(None, &tasks)
    }

    /// 解析变更的中文显示标题（优先已加载摘要，其次读取 `proposal.md`，最后回退 `slug`）
    pub fn resolve_change_display_title(&self, spec_root: Option<&Path>, slug: &str) -> String {
        if let Some(root) = spec_root
            && let Some(title) = self
                .board_overview_changes
                .iter()
                .find(|c| c.name == slug && same_normalized_path(&c.spec_root, root))
                .and_then(|c| c.title.as_deref())
                .map(str::trim)
                .filter(|t| !t.is_empty())
        {
            return title.to_string();
        }
        if let Some(root) = spec_root {
            let proposal_path = root
                .join("openspec")
                .join("changes")
                .join(slug)
                .join("proposal.md");
            if proposal_path.is_file()
                && let Some(title) = extract_proposal_title_from_file(&proposal_path)
            {
                let trimmed = title.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            }
        }
        slug.to_string()
    }

    /// 为未手动重命名（`custom_title.is_none()`）的派发会话设置中文标题
    fn maybe_set_auto_chinese_session_title(
        &self,
        ws_id: WorkspaceId,
        agent_name: &str,
        zh_title: String,
    ) {
        let clean = zh_title.trim();
        if clean.is_empty() {
            return;
        }
        self.hub
            .set_terminal_auto_title(ws_id, agent_name, clean.to_string());
    }

    fn compute_active_tasks_md_hash(
        &self,
        ws_id: WorkspaceId,
        spec_root: &Path,
        chg: &str,
    ) -> u64 {
        let flow_cfg = self.hub.workspace_flow_config(ws_id);
        let (spec_change_id, biz_repo_paths) = self
            .store
            .lock()
            .ok()
            .and_then(|s| {
                s.get_workspace(ws_id)
                    .and_then(|w| w.worktree_spec())
                    .map(|spec| {
                        (
                            spec.change_id.clone(),
                            spec.business_repos()
                                .into_iter()
                                .map(|r| r.worktree_path.clone())
                                .collect::<Vec<_>>(),
                        )
                    })
            })
            .unwrap_or_default();
        let change_id = spec_change_id.as_deref().or(flow_cfg.change_id.as_deref());
        let extra_dirs = collect_subrepo_change_dirs(spec_root, chg, &biz_repo_paths, change_id);
        hash_tasks_md_files(spec_root, chg, &extra_dirs)
    }

    pub fn active_flow_tasks(&self, ws_id: WorkspaceId) -> Vec<FlowTask> {
        let cfg = self.hub.workspace_flow_config(ws_id);
        if cfg.mode == FlowMode::Scratch {
            self.hub.sync_and_get_flow_tasks(ws_id, None)
        } else if cfg.active_change.is_none() {
            Vec::new()
        } else {
            let md_tasks = self
                .openspec_snapshot
                .as_ref()
                .filter(|s| s.selected_change == cfg.active_change)
                .map(|s| s.tasks.as_slice());
            self.hub.sync_and_get_flow_tasks(ws_id, md_tasks)
        }
    }

    #[allow(dead_code)]
    pub fn resolved_role_agent(&self, ws_id: WorkspaceId, role: &str) -> Option<String> {
        let cfg = self.hub.workspace_flow_config(ws_id);
        let alive: Vec<(String, String)> = self
            .hub
            .workspace_terminals(ws_id)
            .into_iter()
            .filter(|t| t.is_alive())
            .map(|t| (t.agent_name.clone(), t.provider_id.clone()))
            .collect();
        resolve_effective_role_agent(
            &cfg.role_bindings,
            role,
            &alive,
            self.active_terminal.as_deref(),
        )
    }

    pub fn switch_flow_to_scratch(&mut self, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        let mut cfg = self.hub.workspace_flow_config(ws_id);
        cfg.mode = FlowMode::Scratch;
        cfg.active_change = None;
        self.hub.set_workspace_flow_config(ws_id, cfg);
        self.openspec_selected_change = None;
        if let Some(snap) = self.openspec_snapshot.as_mut() {
            snap.selected_change = None;
            snap.artifacts.clear();
            snap.tasks.clear();
            snap.tasks_path = None;
            snap.done_tasks = 0;
            snap.total_tasks = 0;
            snap.is_planning_complete = false;
        }
        self.board_validate_reports.remove(&ws_id);
        self.board_dispatch_state.remove(&ws_id);
        self.board_apply_dispatch_state.remove(&ws_id);
        self.last_tasks_poll_hash.remove(&ws_id);
        self.board_selected_task_key = None;
        self.board_selected_artifact_id = None;
        self.board_selected_artifact_file = None;
        self.board_group_filter = None;
        self.board_assignee_filter = None;
        self.board_tasks_group_dropdown_open = false;
        self.board_design_regen_menu_open = false;
        self.show_full_regenerate_confirm_modal = false;
        self.external_proposal_drift = None;
        self.external_drift_probing = false;
        self.show_external_drift_diff_modal = false;
        self.stage_history_expanded = false;
        self.stage_action_menu_open = false;
        self.show_deliver_modal = false;
        self.show_archive_modal = false;
        self.archive_modal_confirm_step = ArchiveConfirmStep::default();
        self.archive_irreversible_executed = false;
        self.last_archive_report = None;
        self.show_baseline_restore_confirm = false;
        self.baseline_restore_preview = None;
        self.board_sub_view = BoardSubView::Tasks;
        self.set_notice(false, "已切换至「临时任务 (Scratch)」模式", cx);
        cx.notify();
    }

    pub fn switch_flow_to_change(
        &mut self,
        root: PathBuf,
        store_id: Option<String>,
        change: String,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        let change_dir = root.join("openspec").join("changes").join(&change);
        let is_quick = change_dir.join(".openspec.yaml").is_file()
            && fs::read_to_string(change_dir.join(".openspec.yaml"))
                .map(|s| s.contains("skip_specs: true"))
                .unwrap_or(false);
        let mut cfg = self.hub.workspace_flow_config(ws_id);
        cfg.mode = if is_quick {
            FlowMode::Quick
        } else {
            FlowMode::SpecDriven
        };
        cfg.spec_root = Some(root.clone());
        cfg.store_id = store_id;
        cfg.active_change = Some(change.clone());
        self.hub.set_workspace_flow_config(ws_id, cfg);

        self.openspec_selected_root = Some(root);
        self.openspec_selected_change = Some(change.clone());
        self.board_validate_reports.remove(&ws_id);
        self.board_dispatch_state.remove(&ws_id);
        self.board_apply_dispatch_state.remove(&ws_id);
        self.last_tasks_poll_hash.remove(&ws_id);
        self.board_selected_task_key = None;
        self.board_selected_artifact_id = None;
        self.board_selected_artifact_file = None;
        self.board_group_filter = None;
        self.board_assignee_filter = None;
        self.board_tasks_group_dropdown_open = false;
        self.board_design_regen_menu_open = false;
        self.show_full_regenerate_confirm_modal = false;
        self.external_proposal_drift = None;
        self.external_drift_probing = false;
        self.show_external_drift_diff_modal = false;
        self.stage_history_expanded = false;
        self.stage_action_menu_open = false;
        self.show_deliver_modal = false;
        self.show_archive_modal = false;
        self.archive_modal_confirm_step = ArchiveConfirmStep::default();
        self.archive_irreversible_executed = false;
        self.last_archive_report = None;
        self.show_baseline_restore_confirm = false;
        self.baseline_restore_preview = None;
        self.refresh_openspec_snapshot(cx);
        self.set_notice(false, format!("已切换至 OpenSpec 变更: {change}"), cx);
    }

    /// 从未合并的本地/远端分支获取 OpenSpec 变更：
    /// 若当前为 Worktree 且 `root` 为外部未挂载的 SpecHub 主仓，则以该分支为基线自动挂载为 Worktree 子仓；
    /// 否则在工作区对应干净仓库内检出该分支，并切换绑定至该变更。
    pub fn switch_flow_to_branch_change(
        &mut self,
        root: PathBuf,
        change: String,
        source_branch: String,
        cx: &mut Context<Self>,
    ) {
        let (Some(project), Some(ws)) = (self.active_project(), self.active_workspace()) else {
            return;
        };
        let ws_id = ws.id;
        let clean_branch = source_branch.trim().to_string();
        if clean_branch.is_empty() {
            self.switch_flow_to_change(root, None, change, cx);
            return;
        }
        let local_branch = clean_branch
            .strip_prefix("origin/")
            .unwrap_or(&clean_branch)
            .to_string();
        self.set_notice(
            false,
            format!("正在从分支 {clean_branch} 获取变更 {change}..."),
            cx,
        );

        let clean_branch_bg = clean_branch.clone();
        let change_bg = change.clone();
        cx.spawn(async move |this, cx| {
            let res: anyhow::Result<(PathBuf, Option<Workspace>)> = cx
                .background_executor()
                .spawn(async move {
                    let mut ws_clone = ws;
                    if let Some(spec) = ws_clone.worktree_spec()
                        && let Some(hub_cfg) = project.spec_hub.as_ref()
                    {
                        let mounted_hub_path = spec
                            .mounted_repos
                            .iter()
                            .find(|r| {
                                r.is_spec_hub || same_normalized_path(&r.origin_repo_path, &hub_cfg.path)
                            })
                            .map(|r| r.worktree_path.clone());
                        if let Some(m_path) = mounted_hub_path
                            && (same_normalized_path(&root, &hub_cfg.path)
                                || same_normalized_path(&root, &m_path))
                        {
                            checkout_git_branch_clean(&m_path, &clean_branch_bg, &local_branch)?;
                            if let Some(spec_mut) = ws_clone.worktree_spec_mut() {
                                if spec_mut.change_slug.is_none() {
                                    spec_mut.change_slug = Some(change_bg.clone());
                                }
                                for r in &mut spec_mut.mounted_repos {
                                    if same_normalized_path(&r.worktree_path, &m_path) {
                                        r.branch = local_branch.clone();
                                        if r.spec_change_slug.is_none() {
                                            r.spec_change_slug = Some(change_bg.clone());
                                        }
                                    }
                                }
                            }
                            return Ok((m_path, Some(ws_clone)));
                        }

                        if same_normalized_path(&root, &hub_cfg.path) && hub_cfg.path.join(".git").exists()
                        {
                            let hub_dir_name = hub_cfg
                                .repo_name
                                .clone()
                                .or_else(|| {
                                    hub_cfg
                                        .path
                                        .file_name()
                                        .and_then(|s| s.to_str())
                                        .map(str::to_string)
                                })
                                .unwrap_or_else(|| "spec-hub".to_string());
                            let plan = RepoMountPlan {
                                repo_query: hub_dir_name.clone(),
                                base_override: Some(clean_branch_bg.clone()),
                                branch_override: Some(local_branch.clone()),
                                is_spec_hub: true,
                                origin_override: if project.find_repo(&hub_dir_name).is_some() {
                                    None
                                } else {
                                    Some(hub_cfg.path.clone())
                                },
                            };
                            add_sub_repos_ex(&project, &mut ws_clone, &[plan])?;
                            let mounted_path = ws_clone
                                .worktree_spec()
                                .and_then(|s| {
                                    s.mounted_repos
                                        .iter()
                                        .find(|r| r.is_spec_hub || r.repo_name == hub_dir_name)
                                        .map(|r| r.worktree_path.clone())
                                })
                                .unwrap_or_else(|| root.clone());
                            if let Some(spec_mut) = ws_clone.worktree_spec_mut() {
                                if spec_mut.change_slug.is_none() {
                                    spec_mut.change_slug = Some(change_bg.clone());
                                }
                                for r in &mut spec_mut.mounted_repos {
                                    if r.is_spec_hub || r.repo_name == hub_dir_name {
                                        r.is_spec_hub = true;
                                        if r.spec_change_slug.is_none() {
                                            r.spec_change_slug = Some(change_bg.clone());
                                        }
                                    }
                                }
                            }
                            return Ok((mounted_path, Some(ws_clone)));
                        }
                    }

                    checkout_git_branch_clean(&root, &clean_branch_bg, &local_branch)?;
                    if let Some(spec_mut) = ws_clone.worktree_spec_mut() {
                        if spec_mut.change_slug.is_none() {
                            spec_mut.change_slug = Some(change_bg.clone());
                        }
                        for r in &mut spec_mut.mounted_repos {
                            if same_normalized_path(&r.worktree_path, &root) {
                                r.branch = local_branch.clone();
                                if r.spec_change_slug.is_none() {
                                    r.spec_change_slug = Some(change_bg.clone());
                                }
                            }
                        }
                        return Ok((root, Some(ws_clone)));
                    }
                    Ok((root, None))
                })
                .await;

            let _ = this.update(cx, |app, cx| match res {
                Ok((target_root, ws_updated_opt)) => {
                    if let Some(ws_updated) = ws_updated_opt {
                        if let Ok(mut store) = app.store.lock() {
                            let _ = store.update_workspace(ws_updated);
                        }
                    }
                    if app.active_workspace_id == Some(ws_id) {
                        app.rebuild_overlay_for_workspace(ws_id, cx);
                        app.refresh_diffs(cx);
                        app.refresh_rail_spec_overview(cx);
                        app.switch_flow_to_change(target_root, None, change.clone(), cx);
                        app.set_notice(
                            false,
                            format!("已从分支 {clean_branch} 获取并切换变更: {change}"),
                            cx,
                        );
                    }
                }
                Err(e) => {
                    app.set_notice(true, format!("获取分支变更失败: {e:#}"), cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn select_openspec_root(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.openspec_selected_root = Some(root.clone());
        self.openspec_selected_change = None;
        self.external_proposal_drift = None;
        self.external_drift_probing = false;
        self.show_external_drift_diff_modal = false;
        self.show_full_regenerate_confirm_modal = false;
        self.board_design_regen_menu_open = false;
        self.board_tasks_group_dropdown_open = false;
        self.stage_history_expanded = false;
        self.stage_action_menu_open = false;
        self.show_deliver_modal = false;
        self.show_archive_modal = false;
        self.archive_modal_confirm_step = ArchiveConfirmStep::default();
        self.archive_irreversible_executed = false;
        self.last_archive_report = None;
        self.show_baseline_restore_confirm = false;
        self.baseline_restore_preview = None;
        if let Some(ws_id) = self.active_workspace_id {
            self.board_validate_reports.remove(&ws_id);
            self.board_dispatch_state.remove(&ws_id);
            self.board_apply_dispatch_state.remove(&ws_id);
            self.last_tasks_poll_hash.remove(&ws_id);
            self.board_selected_artifact_id = None;
            self.board_selected_artifact_file = None;
            let mut cfg = self.hub.workspace_flow_config(ws_id);
            cfg.spec_root = Some(root);
            if cfg.mode != FlowMode::Scratch {
                cfg.active_change = None;
            }
            self.hub.set_workspace_flow_config(ws_id, cfg);
        }
        self.refresh_openspec_snapshot(cx);
    }

    /// 列出「+ 新建需求」与「拍板生成需求文档」可选 OpenSpec 规范根目录（按优先级去重）
    pub fn list_available_spec_roots_for_new_req(&self) -> Vec<(String, PathBuf)> {
        let mut out: Vec<(String, PathBuf)> = Vec::new();
        let mut seen: Vec<PathBuf> = Vec::new();
        let mut push_unique = |label: String, path: PathBuf| {
            if path.as_os_str().is_empty() {
                return;
            }
            if seen.iter().any(|existing| same_normalized_path(existing, &path)) {
                return;
            }
            seen.push(path.clone());
            out.push((label, path));
        };

        if let Some(proj) = self.active_project()
            && let Some(hub) = proj.spec_hub.as_ref()
        {
            let name = hub
                .repo_name
                .clone()
                .or_else(|| {
                    hub.path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| "SpecHub".to_string());
            push_unique(format!("{name} [推荐]"), hub.path.clone());
        }

        if let Some(sel) = self
            .openspec_selected_root
            .clone()
            .or_else(|| self.openspec_snapshot.as_ref().and_then(|s| s.spec_root.clone()))
        {
            let name = sel
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("当前规范路径");
            push_unique(format!("{name} (当前规范路径)"), sel);
        }

        for st in &self.openspec_stores {
            push_unique(format!("{} (OpenSpec Store)", st.id), st.path.clone());
        }

        if let Some(ws) = self.active_workspace() {
            if let Some(spec) = ws.worktree_spec() {
                for r in &spec.mounted_repos {
                    if r.is_spec_hub {
                        push_unique(
                            format!("{} (工作区 SpecHub)", r.repo_name),
                            r.worktree_path.clone(),
                        );
                    }
                }
            }
            if let Some(proj) = self.active_project() {
                let eff = ws.effective_dir(&proj).to_path_buf();
                push_unique(format!("{} (工作区目录)", ws.name), eff);
                push_unique(format!("{} (项目根)", proj.name), proj.root_path.clone());
            }
        }

        out
    }

    /// 解析当前选定用于新建需求/拍板生成 proposal.md 的 OpenSpec 规范根目录
    pub fn resolve_selected_new_req_spec_root(&self) -> Option<PathBuf> {
        self.new_req_selected_spec_root
            .clone()
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| {
                self.active_project()
                    .and_then(|p| p.spec_hub.map(|h| h.path))
            })
            .or_else(|| self.openspec_selected_root.clone())
            .or_else(|| {
                self.openspec_snapshot
                    .as_ref()
                    .and_then(|s| s.spec_root.clone())
            })
            .or_else(|| self.openspec_stores.first().map(|s| s.path.clone()))
            .or_else(|| self.active_workspace_ctx_paths().map(|(ws_cwd, _, _)| ws_cwd))
    }

    fn resolve_or_create_root_for_new_change(
        &mut self,
        ws_id: WorkspaceId,
        slug: &str,
        chosen_root_opt: Option<PathBuf>,
        create_hub_wt_if_matched: bool,
        cx: &mut Context<Self>,
    ) -> Option<(WorkspaceId, PathBuf, Option<String>)> {
        let cur_is_virtual = self
            .active_workspace()
            .is_some_and(|w| w.worktree_spec().is_none());
        let active_proj = self.active_project();
        let auto_hub_wt = create_hub_wt_if_matched
            && cur_is_virtual
            && active_proj
                .as_ref()
                .and_then(|p| p.spec_hub.as_ref())
                .is_some_and(|h| {
                    h.mode == SpecHubMode::BranchPr
                        && (h.repo_name.is_some() || h.path.join(".git").exists())
                        && chosen_root_opt
                            .as_ref()
                            .is_some_and(|cr| same_normalized_path(cr, &h.path))
                });

        if auto_hub_wt {
            let project = active_proj.unwrap();
            let dup_exists = self.workspaces_for_project(project.id).into_iter().any(|w| {
                w.worktree_spec().is_some_and(|s| {
                    s.change_slug.as_deref() == Some(slug) || w.name == slug
                })
            });
            if dup_exists {
                self.set_notice(
                    true,
                    format!("已存在同名需求 Worktree: {slug}，请直接切入该工作区或修改英文标识"),
                    cx,
                );
                return None;
            }
            let hub_cfg = project.spec_hub.as_ref().unwrap();
            let hub_dir_name = hub_cfg
                .repo_name
                .clone()
                .or_else(|| {
                    hub_cfg
                        .path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| "spec-hub".to_string());
            let default_base = project
                .find_repo(&hub_dir_name)
                .map(|r| project.resolve_base_branch(r))
                .unwrap_or_else(|| "master".to_string());
            let origin_base = format!("origin/{default_base}");
            let base_override = Command::new("git")
                .arg("-C")
                .arg(&hub_cfg.path)
                .args(["rev-parse", "--verify", "--quiet", &origin_base])
                .output()
                .is_ok_and(|o| o.status.success())
                .then_some(origin_base);
            let plan = RepoMountPlan {
                repo_query: hub_dir_name,
                base_override,
                branch_override: None,
                is_spec_hub: true,
                origin_override: if hub_cfg.repo_name.is_none() {
                    Some(hub_cfg.path.clone())
                } else {
                    None
                },
            };
            let new_ws = match create_spec_worktree_workspace(
                &project,
                slug,
                Some(slug),
                None,
                None,
                &[plan],
            ) {
                Ok(ws) => ws,
                Err(e) => {
                    self.set_notice(true, format!("创建 SpecHub Worktree 失败: {e:#}"), cx);
                    return None;
                }
            };
            let new_ws_id = new_ws.id;
            let hub_repo = new_ws
                .worktree_spec()
                .and_then(|s| s.mounted_repos.iter().find(|r| r.is_spec_hub))
                .cloned();
            let hub_root = hub_repo
                .as_ref()
                .map(|r| r.worktree_path.clone())
                .unwrap_or_else(|| hub_cfg.path.clone());
            let created_hub_branch = hub_repo.map(|r| r.branch);

            let store_arc = self.store.clone();
            let save_res = store_arc
                .lock()
                .map_err(|e| anyhow::anyhow!("Store 锁异常: {e}"))
                .and_then(|mut store| store.add_workspace(new_ws));
            if let Err(e) = save_res {
                self.set_notice(true, format!("保存工作区失败: {e:#}"), cx);
                return None;
            }
            self.select_workspace(project.id, new_ws_id, cx);
            return Some((new_ws_id, hub_root, created_hub_branch));
        }

        let Some(root) = chosen_root_opt.or_else(|| {
            self.active_workspace_ctx_paths()
                .map(|(ws_cwd, _, _)| ws_cwd)
        }) else {
            self.set_notice(true, "请先选择工作区或规范存放路径", cx);
            return None;
        };
        if !dir_has_openspec(&root)
            && let Err(e) = init_openspec_repo(&root)
        {
            self.set_notice(true, format!("初始化 OpenSpec 失败: {e:#}"), cx);
            return None;
        }
        Some((ws_id, root, None))
    }

    /// 一句话立项：自动/手动生成 slug，创建 Quick / SpecDriven 变更；先就绪 Prompt 再按策略解析终端下发提案
    pub fn quick_create_change_from_ui(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let desc = self
            .board_discovery_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let slug_raw = self
            .board_quick_slug_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if desc.is_empty() && slug_raw.is_empty() && self.board_discovery_attachments.is_empty() {
            self.set_notice(true, "请输入需求描述、附件或变更英文标识", cx);
            return;
        }
        let slug = if !slug_raw.is_empty() {
            slug_raw
        } else if !desc.is_empty() {
            suggest_change_slug(&desc)
        } else if let Some(first_name) = self
            .board_discovery_attachments
            .first()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
        {
            suggest_change_slug(first_name)
        } else {
            suggest_change_slug("")
        };
        let is_quick = self.board_quick_mode == FlowMode::Quick;
        let chosen_root = self.resolve_selected_new_req_spec_root();
        let Some((target_ws_id, root, created_hub_branch)) =
            self.resolve_or_create_root_for_new_change(ws_id, &slug, chosen_root, true, cx)
        else {
            return;
        };

        let created = match create_openspec_change_ex(&root, &slug, is_quick) {
            Ok(c) => c,
            Err(e) => {
                self.set_notice(true, format!("创建变更失败: {e:#}"), cx);
                return;
            }
        };

        let mut cfg = self.hub.workspace_flow_config(target_ws_id);
        cfg.mode = if is_quick {
            FlowMode::Quick
        } else {
            FlowMode::SpecDriven
        };
        cfg.spec_root = Some(root.clone());
        cfg.active_change = Some(created.clone());
        self.hub.set_workspace_flow_config(target_ws_id, cfg);

        let full_brief = compose_brief_with_attachments(&desc, &self.board_discovery_attachments);
        let prop_path = root
            .join("openspec")
            .join("changes")
            .join(&created)
            .join("proposal.md");
        let raw_md = if prop_path.is_file() {
            fs::read_to_string(&prop_path).unwrap_or_default()
        } else if !full_brief.is_empty() {
            let zh_title = extract_chinese_proposal_title(&full_brief, &created);
            format!(
                "# {zh_title}\n\n## Why\n\n{full_brief}\n\n## What Changes\n\n- 待补充或由规划终端细化\n"
            )
        } else {
            let zh_title = extract_chinese_proposal_title("", &created);
            format!(
                "# {zh_title}\n\n## Why\n\n待补充需求背景与目标。\n\n## What Changes\n\n- 待补充需求范围。\n"
            )
        };
        let clean_md = if prop_path.is_file() {
            raw_md
        } else {
            let md = raw_md.trim_start_matches(['\r', '\n']).to_string();
            if let Some(parent) = prop_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(&prop_path, &md);
            md
        };
        let baseline = ProposalBaseline {
            content_sha256: compute_sha256_hex(&clean_md),
            version: 1,
            git_commit: read_git_head_short(&root),
            recorded_at: now_unix_i64(),
            snapshot_rel_path: String::new(),
        };
        let _ = self
            .hub
            .flow_set_proposal_baseline(target_ws_id, baseline, &clean_md);

        if let Some(disc_id) = self.promoting_discovery_id.take() {
            self.ensure_discovery_history_loaded(ws_id);
            let active_draft_dir = self
                .active_discovery_draft_id
                .as_deref()
                .map(|did| Self::discovery_prompts_root(ws_id).join(discovery_dir_name_for_id(did)));
            if let Some(list) = self.board_discovery_history.get_mut(&ws_id)
                && let Some(rec) = list.iter_mut().find(|r| r.id == disc_id)
            {
                rec.promoted_change = Some(created.clone());
                rec.status = "promoted".to_string();
                rec.updated_at = Some(now_unix_i64() as u64);
                save_discovery_history_disk(ws_id, list, active_draft_dir.as_deref());
            }
        }
        self.openspec_selected_root = Some(root.clone());
        self.openspec_selected_change = Some(created.clone());
        self.board_validate_reports.remove(&target_ws_id);
        self.board_dispatch_state.remove(&target_ws_id);
        self.board_apply_dispatch_state.remove(&target_ws_id);
        self.last_tasks_poll_hash.remove(&target_ws_id);
        self.board_selected_artifact_id = None;
        self.board_selected_artifact_file = None;
        self.show_new_req_modal = false;
        self.board_discovery_view_mode = DiscoveryEditorViewMode::Edit;
        self.board_discovery_selected_id = None;
        self.active_discovery_draft_id = None;
        self.board_discovery_attachments.clear();
        self.board_discovery_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.discovery_draft_has_text = false;
        self.board_quick_slug_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.refresh_openspec_snapshot(cx);
        self.refresh_rail_spec_overview(cx);

        if !full_brief.is_empty() {
            let quick_choice = self.board_discovery_session.clone();
            let prompt_dir = arbiter_home()
                .join("workspaces")
                .join(target_ws_id.to_string())
                .join("prompts");
            let (business_repos, change_id) =
                self.collect_active_business_repos_and_change_id(target_ws_id);
            let scope_ctx = self.build_repo_scope_dispatch_context(target_ws_id);
            let chg_clone = created.clone();
            let root_for_title = root.clone();
            let change_for_title = created.clone();
            let branch_note = created_hub_branch
                .as_deref()
                .map(|b| format!("（已建隔离分支 {b}）"))
                .unwrap_or_default();
            let wh = window.window_handle();
            cx.spawn(async move |this, cx| {
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        prepare_openspec_stage_dispatch_ex_with_scope(
                            &root,
                            &chg_clone,
                            "proposal",
                            &prompt_dir,
                            Some(&full_brief),
                            &business_repos,
                            change_id.as_deref(),
                            scope_ctx.as_ref(),
                        )
                    })
                    .await;
                let _ = wh.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |app, cx| match res {
                        Ok((_, short_msg)) => {
                            let Some((planner, newly_spawned)) = app
                                .resolve_board_dispatch_terminal(
                                    target_ws_id,
                                    BoardDispatchRole::Planner,
                                    &quick_choice,
                                    window,
                                    cx,
                                )
                            else {
                                return;
                            };
                            if newly_spawned {
                                app.active_tab = MainTab::Swarm;
                                app.activate_workspace_terminal(
                                    target_ws_id,
                                    Some(planner.clone()),
                                );
                                let fh =
                                    app.ensure_terminal_focus_handle(target_ws_id, &planner, cx);
                                fh.focus(window, cx);
                            }
                            if let Err(e) = app.hub.dispatch_human_message(
                                target_ws_id,
                                &planner,
                                short_msg,
                            ) {
                                app.set_notice(
                                    true,
                                    format!("已立项 {created}{branch_note}，派发提案失败: {e:#}"),
                                    cx,
                                );
                            } else {
                                app.board_dispatch_state.insert(
                                    target_ws_id,
                                    OpenSpecDispatchState {
                                        active_phase: Some("proposal".to_string()),
                                        target_agent: Some(planner.clone()),
                                        dispatched_at: now_unix_i64(),
                                        ..Default::default()
                                    },
                                );
                                let zh_title = app.resolve_change_display_title(
                                    Some(&root_for_title),
                                    &change_for_title,
                                );
                                app.maybe_set_auto_chinese_session_title(
                                    target_ws_id,
                                    &planner,
                                    format!("需求提案 · {zh_title}"),
                                );
                                if newly_spawned {
                                    app.set_notice(
                                        false,
                                        format!(
                                            "已创建 {created}{branch_note}，自动启动 @{planner} 并排队派发提案"
                                        ),
                                        cx,
                                    );
                                } else {
                                    app.set_notice(
                                        false,
                                        format!(
                                            "已创建 {created}{branch_note} 并派发提案给 @{planner}"
                                        ),
                                        cx,
                                    );
                                }
                            }
                        }
                        Err(e) => {
                            app.set_notice(
                                true,
                                format!("已立项 {created}{branch_note}，生成指令失败: {e:#}"),
                                cx,
                            );
                        }
                    });
                });
            })
            .detach();
        } else if let Some(b) = created_hub_branch {
            self.set_notice(
                false,
                format!("已创建隔离 Worktree {created}（分支: {b}）"),
                cx,
            );
        } else {
            self.set_notice(false, format!("已创建 OpenSpec 变更: {created}"), cx);
        }
        cx.notify();
    }

    /// 拍板定型后在选定 OpenSpec 规范仓库生成或更新带版本头的完整 `proposal.md`（严禁越权生成方案/任务）
    pub fn finalize_discovery_to_proposal(
        &mut self,
        discovery_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };

        let target_disc_id = discovery_id
            .or_else(|| self.promoting_discovery_id.clone())
            .or_else(|| {
                if self.show_new_req_modal {
                    self.board_discovery_selected_id.clone()
                } else {
                    None
                }
            });
        let disc_rec = if let Some(ref did) = target_disc_id {
            self.ensure_discovery_history_loaded(ws_id);
            self.board_discovery_history
                .get(&ws_id)
                .and_then(|list| list.iter().find(|r| r.id == *did))
                .cloned()
        } else {
            None
        };

        let existing_active = self
            .openspec_snapshot
            .as_ref()
            .and_then(|s| Some((s.spec_root.clone()?, s.selected_change.clone()?)))
            .or_else(|| {
                let cfg = self.hub.workspace_flow_config(ws_id);
                if cfg.mode != FlowMode::Scratch {
                    Some((cfg.spec_root?, cfg.active_change?))
                } else {
                    None
                }
            });

        let modal_desc = self
            .board_discovery_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let slug_raw = self
            .board_quick_slug_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let from_board_existing = target_disc_id.is_none()
            && !self.show_new_req_modal
            && existing_active.is_some();

        let (target_ws_id, root, slug, discussion_context, created_hub_branch) =
            if from_board_existing {
                let (sr, chg) = existing_active.unwrap();
                let prop_path = sr
                    .join("openspec")
                    .join("changes")
                    .join(&chg)
                    .join("proposal.md");
                let existing_body = fs::read_to_string(&prop_path).unwrap_or_default();
                let ctx = if !modal_desc.is_empty() {
                    compose_brief_with_attachments(&modal_desc, &self.board_discovery_attachments)
                } else {
                    existing_body
                };
                (ws_id, sr, chg, ctx, None)
            } else {
                let discussion_context = if let Some(ref rec) = disc_rec {
                    let brief = compose_brief_with_attachments(&rec.body, &rec.attachments);
                    if let Some(pf) = rec.prompt_file.as_ref() {
                        format!("- 孵化上下文文件: `{}`\n\n{brief}", pf.display())
                    } else {
                        brief
                    }
                } else {
                    compose_brief_with_attachments(&modal_desc, &self.board_discovery_attachments)
                };

                let slug = if let Some(promoted) = disc_rec
                    .as_ref()
                    .and_then(|r| r.promoted_change.as_ref())
                    .filter(|s| !s.trim().is_empty())
                {
                    promoted.clone()
                } else if !slug_raw.is_empty() {
                    slug_raw
                } else if let Some(ref rec) = disc_rec {
                    if !rec.body.trim().is_empty() {
                        suggest_change_slug(&rec.body)
                    } else {
                        suggest_change_slug(&rec.title)
                    }
                } else if !discussion_context.trim().is_empty() {
                    suggest_change_slug(&discussion_context)
                } else if let Some((_, ref active_chg)) = existing_active {
                    active_chg.clone()
                } else {
                    self.set_notice(true, "请先填写需求描述、选择孵化记录或指定变更标识", cx);
                    return;
                };

                let chosen_root = self.resolve_selected_new_req_spec_root();
                let change_already_exists = chosen_root
                    .as_ref()
                    .is_some_and(|r| r.join("openspec").join("changes").join(&slug).is_dir());
                let Some((t_ws, root, branch)) = self.resolve_or_create_root_for_new_change(
                    ws_id,
                    &slug,
                    chosen_root,
                    !change_already_exists,
                    cx,
                ) else {
                    return;
                };
                let final_slug = if !root.join("openspec").join("changes").join(&slug).is_dir() {
                    let is_quick = self.board_quick_mode == FlowMode::Quick;
                    match create_openspec_change_ex(&root, &slug, is_quick) {
                        Ok(c) => c,
                        Err(e) => {
                            self.set_notice(true, format!("创建变更目录失败: {e:#}"), cx);
                            return;
                        }
                    }
                } else {
                    slug
                };
                (t_ws, root, final_slug, discussion_context, branch)
            };

        let is_quick = self.board_quick_mode == FlowMode::Quick;
        let mut cfg = self.hub.workspace_flow_config(target_ws_id);
        if cfg.mode == FlowMode::Scratch {
            cfg.mode = if is_quick {
                FlowMode::Quick
            } else {
                FlowMode::SpecDriven
            };
        }
        cfg.spec_root = Some(root.clone());
        cfg.active_change = Some(slug.clone());
        self.hub.set_workspace_flow_config(target_ws_id, cfg);

        let prop_path = root
            .join("openspec")
            .join("changes")
            .join(&slug)
            .join("proposal.md");
        let existing_prop = fs::read_to_string(&prop_path).unwrap_or_default();
        let parsed = parse_proposal_version_header(&existing_prop);
        let overlay = self.hub.flow_get_overlay(target_ws_id);
        let next_version = overlay.proposal_version.max(parsed.version).max(1);
        let summary_text = if existing_prop.trim().is_empty() || next_version <= 1 {
            "初始需求定型"
        } else {
            "拍板定型需求文档"
        };
        let date_str = today_ymd();
        let seeded_prop = if existing_prop.trim().is_empty() {
            let title_src = disc_rec
                .as_ref()
                .map(|rec| {
                    if !rec.body.trim().is_empty() {
                        rec.body.as_str()
                    } else {
                        rec.title.as_str()
                    }
                })
                .unwrap_or(discussion_context.as_str());
            let zh_title = extract_chinese_proposal_title(title_src, &slug);
            let md = if discussion_context.trim().is_empty() {
                format!("# {zh_title}\n\n## Why\n\n待完善业务背景与需求目标。\n")
            } else {
                format!("# {zh_title}\n\n## Why\n\n{}\n", discussion_context.trim())
            };
            if let Some(parent) = prop_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(&prop_path, &md);
            md
        } else {
            existing_prop
        };

        if overlay.proposal_baseline.is_none() {
            let baseline = ProposalBaseline {
                content_sha256: compute_sha256_hex(&seeded_prop),
                version: next_version,
                git_commit: read_git_head_short(&root),
                recorded_at: now_unix_i64(),
                snapshot_rel_path: String::new(),
            };
            let _ = self
                .hub
                .flow_set_proposal_baseline(target_ws_id, baseline, &seeded_prop);
        }

        if let Some(ref disc_id) = target_disc_id {
            self.ensure_discovery_history_loaded(ws_id);
            let active_draft_dir = self
                .active_discovery_draft_id
                .as_deref()
                .map(|did| Self::discovery_prompts_root(ws_id).join(discovery_dir_name_for_id(did)));
            if let Some(list) = self.board_discovery_history.get_mut(&ws_id)
                && let Some(rec) = list.iter_mut().find(|r| r.id == *disc_id)
            {
                rec.promoted_change = Some(slug.clone());
                rec.status = "promoted".to_string();
                rec.updated_at = Some(now_unix_i64() as u64);
                save_discovery_history_disk(ws_id, list, active_draft_dir.as_deref());
            }
        }

        self.openspec_selected_root = Some(root.clone());
        self.openspec_selected_change = Some(slug.clone());
        self.board_validate_reports.remove(&target_ws_id);
        self.board_dispatch_state.remove(&target_ws_id);
        self.board_apply_dispatch_state.remove(&target_ws_id);
        self.last_tasks_poll_hash.remove(&target_ws_id);
        self.board_selected_artifact_id = None;
        self.board_selected_artifact_file = None;
        if self.show_new_req_modal {
            self.show_new_req_modal = false;
            self.promoting_discovery_id = None;
            self.board_discovery_view_mode = DiscoveryEditorViewMode::Edit;
            self.board_discovery_selected_id = None;
            self.active_discovery_draft_id = None;
            self.board_discovery_attachments.clear();
            self.board_discovery_input
                .update(cx, |i, cx| i.set_value("", window, cx));
            self.discovery_draft_has_text = false;
            self.board_quick_slug_input
                .update(cx, |i, cx| i.set_value("", window, cx));
        }
        self.refresh_openspec_snapshot(cx);
        self.refresh_rail_spec_overview(cx);

        let choice = if from_board_existing {
            self.board_dispatch_session_for(target_ws_id)
        } else {
            self.board_discovery_session.clone()
        };
        let branch_note = created_hub_branch
            .as_deref()
            .map(|b| format!("（已建隔离分支 {b}）"))
            .unwrap_or_default();
        let slug_clone = slug.clone();
        let root_for_title = root.clone();
        let slug_for_title = slug.clone();
        let summary_owned = summary_text.to_string();
        let prompt_root = Self::discovery_prompts_root(target_ws_id);
        let wh = window.window_handle();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    prepare_openspec_proposal_finalize_dispatch(
                        Some(&prompt_root),
                        &slug_clone,
                        &discussion_context,
                        &root,
                        next_version,
                        &summary_owned,
                        &date_str,
                    )
                })
                .await;
            let _ = wh.update(cx, |_, window, cx| {
                let _ = this.update(cx, |app, cx| match res {
                    Ok((_, short_msg)) => {
                        let Some((planner, newly_spawned)) = app.resolve_board_dispatch_terminal(
                            target_ws_id,
                            BoardDispatchRole::Planner,
                            &choice,
                            window,
                            cx,
                        ) else {
                            return;
                        };
                        if newly_spawned {
                            app.active_tab = MainTab::Swarm;
                            app.activate_workspace_terminal(target_ws_id, Some(planner.clone()));
                            let fh = app.ensure_terminal_focus_handle(target_ws_id, &planner, cx);
                            fh.focus(window, cx);
                        }
                        match app
                            .hub
                            .dispatch_human_message(target_ws_id, &planner, short_msg)
                        {
                            Ok(()) => {
                                app.board_dispatch_state.insert(
                                    target_ws_id,
                                    OpenSpecDispatchState {
                                        active_phase: Some("proposal".to_string()),
                                        target_agent: Some(planner.clone()),
                                        dispatched_at: now_unix_i64(),
                                        ..Default::default()
                                    },
                                );
                                let zh_title = app.resolve_change_display_title(
                                    Some(&root_for_title),
                                    &slug_for_title,
                                );
                                app.maybe_set_auto_chinese_session_title(
                                    target_ws_id,
                                    &planner,
                                    format!("需求提案 · {zh_title}"),
                                );
                                app.set_notice(
                                    false,
                                    format!(
                                        "已拍板立项 {slug}{branch_note}，派发给 @{planner} 生成完整 proposal.md (v{next_version})"
                                    ),
                                    cx,
                                );
                            }
                            Err(e) => app.set_notice(true, format!("派发失败: {e:#}"), cx),
                        }
                        cx.notify();
                    }
                    Err(e) => app.set_notice(true, format!("生成拍板指令失败: {e:#}"), cx),
                });
            });
        })
        .detach();
        cx.notify();
    }

    pub fn promote_scratch_to_change_from_ui(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        let root = if let Some(r) = self.openspec_selected_root.clone().or_else(|| {
            self.openspec_snapshot
                .as_ref()
                .and_then(|s| s.spec_root.clone())
        }) {
            r
        } else if let Some((ws_cwd, _, _)) = self.active_workspace_ctx_paths() {
            if let Err(e) = init_openspec_repo(&ws_cwd) {
                self.set_notice(true, format!("初始化 OpenSpec 失败: {e:#}"), cx);
                return;
            }
            ws_cwd
        } else {
            return;
        };
        let ws_name = self
            .active_workspace()
            .map(|w| w.name)
            .unwrap_or_else(|| "scratch-upgrade".to_string());
        let slug = suggest_change_slug(&ws_name);
        match self
            .hub
            .flow_promote_scratch_to_change(ws_id, &root, &slug, true)
        {
            Ok(created) => {
                self.openspec_selected_root = Some(root);
                self.openspec_selected_change = Some(created.clone());
                self.board_apply_dispatch_state.remove(&ws_id);
                self.last_tasks_poll_hash.remove(&ws_id);
                self.board_selected_artifact_id = None;
                self.board_selected_artifact_file = None;
                self.refresh_openspec_snapshot(cx);
                self.set_notice(
                    false,
                    format!("已将临时任务升级为轻量 OpenSpec 变更: {created}"),
                    cx,
                );
            }
            Err(e) => self.set_notice(true, format!("升级失败: {e:#}"), cx),
        }
    }

    pub fn board_add_task_from_ui(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        let title = self
            .board_new_task_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if title.is_empty() {
            self.set_notice(true, "请输入任务内容", cx);
            return;
        }
        let group_raw = self
            .board_new_task_group_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let group_opt = (!group_raw.is_empty())
            .then_some(group_raw)
            .or_else(|| self.board_group_filter.clone());
        let reviewer = self.hub.workspace_flow_config(ws_id).role_bindings.reviewer;
        match self.hub.flow_add_task(
            ws_id,
            group_opt.as_deref(),
            title,
            None,
            reviewer,
            Vec::new(),
            "user",
        ) {
            Ok(task) => {
                self.board_new_task_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                self.board_show_new_task = false;
                self.board_selected_task_key = Some(task.key.clone());
                self.refresh_openspec_snapshot(cx);
                self.set_notice(false, format!("已新建任务 #{}", task.key), cx);
            }
            Err(e) => self.set_notice(true, format!("新建任务失败: {e:#}"), cx),
        }
        cx.notify();
    }

    pub fn board_begin_edit_task(
        &mut self,
        key: String,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.board_editing_task_key = Some(key);
        self.board_edit_task_input.update(cx, |i, cx| {
            i.set_value(title, window, cx);
            i.focus(window, cx);
        });
        cx.notify();
    }

    pub fn board_save_edit_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(ws_id), Some(key)) = (
            self.active_workspace_id,
            self.board_editing_task_key.clone(),
        ) else {
            return;
        };
        let next = self
            .board_edit_task_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if next.is_empty() {
            self.set_notice(true, "任务内容不能为空", cx);
            return;
        }
        match self.hub.flow_edit_task(ws_id, &key, next) {
            Ok(updated) => {
                self.board_editing_task_key = None;
                self.board_selected_task_key = Some(updated.key);
                self.board_edit_task_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                self.refresh_openspec_snapshot(cx);
                self.set_notice(false, "已更新任务文案", cx);
            }
            Err(e) => self.set_notice(true, format!("保存任务失败: {e:#}"), cx),
        }
        cx.notify();
    }

    pub fn board_delete_task(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        match self.hub.flow_delete_task(ws_id, &key) {
            Ok(()) => {
                if self.board_selected_task_key.as_deref() == Some(key.as_str()) {
                    self.board_selected_task_key = None;
                }
                self.refresh_openspec_snapshot(cx);
                self.set_notice(false, format!("已删除任务 #{key}"), cx);
            }
            Err(e) => self.set_notice(true, format!("删除失败: {e:#}"), cx),
        }
        cx.notify();
    }

    pub fn set_active_worktree_primary_repo(
        &mut self,
        repo_name: String,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        let res = self
            .store
            .lock()
            .map_err(|e| anyhow::anyhow!("Store 锁异常: {e}"))
            .and_then(|mut s| s.set_worktree_primary_repo(ws_id, Some(repo_name.clone())));
        match res {
            Ok(_) => {
                self.hub.refresh_workspace_prompt_files(ws_id);
                self.refresh_openspec_snapshot(cx);
                self.set_notice(false, format!("已切换主仓为 {repo_name}"), cx);
            }
            Err(e) => self.set_notice(true, format!("切换主仓失败: {e:#}"), cx),
        }
        cx.notify();
    }

    pub fn board_dispatch_parallel_apply(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let Some((root, change)) = self
            .openspec_snapshot
            .as_ref()
            .and_then(|s| Some((s.spec_root.clone()?, s.selected_change.clone()?)))
        else {
            self.set_notice(true, "请先选择一个 OpenSpec 变更", cx);
            return;
        };

        let all_tasks = self.active_flow_tasks(ws_id);
        let biz_repo_names: Vec<String> = self
            .active_workspace()
            .and_then(|w| w.worktree_spec().cloned())
            .map(|s| {
                s.business_repos()
                    .into_iter()
                    .map(|r| r.repo_name.clone())
                    .collect()
            })
            .unwrap_or_default();
        let single_repo_fallback = if biz_repo_names.len() == 1 {
            biz_repo_names.first().cloned()
        } else {
            None
        };

        let parallel_tasks: Vec<ParallelApplyTask> = all_tasks
            .iter()
            .filter(|t| t.status != SwarmTaskStatus::Done)
            .map(|t| {
                let parsed_repo = t
                    .key
                    .split_once(':')
                    .map(|(prefix, _)| prefix.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        t.group
                            .strip_prefix('[')
                            .and_then(|rest| rest.split_once(']'))
                            .map(|(r, _)| r.trim().to_string())
                            .filter(|s| !s.is_empty())
                    })
                    .or_else(|| single_repo_fallback.clone());
                let ready =
                    t.status == SwarmTaskStatus::Todo && !is_task_blocked(t, &all_tasks);
                ParallelApplyTask {
                    key: t.key.clone(),
                    group: t.group.clone(),
                    title: t.title.clone(),
                    repo_name: parsed_repo,
                    depends_on: t.depends_on.clone(),
                    ready,
                }
            })
            .collect();

        if parallel_tasks.is_empty() {
            self.set_notice(true, "当前没有待实现的未完成任务", cx);
            return;
        }
        if !parallel_tasks.iter().any(|t| t.ready) {
            self.set_notice(true, "当前未完成任务均处于阻塞或进行中状态，暂无可派发的就绪任务", cx);
            return;
        }

        let wave1_keys: Vec<String> = parallel_tasks
            .iter()
            .filter(|t| t.ready)
            .map(|t| t.key.clone())
            .collect();
        let dispatch_choice = self.board_dispatch_session_for(ws_id);
        let (business_repos, primary_repo, change_id, has_external_reviewer) = {
            let flow_cfg = self.hub.workspace_flow_config(ws_id);
            let terms = self.hub.workspace_terminals(ws_id);
            let has_rev = flow_cfg
                .role_bindings
                .reviewer
                .as_deref()
                .map(|r| r.trim().trim_start_matches('@'))
                .filter(|r| !r.is_empty())
                .is_some_and(|rev_name| {
                    terms
                        .iter()
                        .any(|t| t.agent_name == rev_name && t.is_alive() && t.provider_id != "shell")
                });
            let spec_opt = self
                .active_workspace()
                .and_then(|w| w.worktree_spec().cloned());
            let cid = spec_opt
                .as_ref()
                .and_then(|s| s.change_id.clone())
                .or(flow_cfg.change_id);
            let primary = spec_opt.as_ref().and_then(|s| s.resolved_primary_repo());
            let repos = spec_opt
                .map(|s| {
                    s.business_repos()
                        .into_iter()
                        .map(|r| (r.repo_name.clone(), r.worktree_path.clone()))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            (repos, primary, cid, has_rev)
        };
        let is_multi_repo = business_repos.len() >= 2;
        let prompt_dir = arbiter_home()
            .join("workspaces")
            .join(ws_id.to_string())
            .join("prompts");
        let root_for_title = root.clone();
        let change_for_title = change.clone();
        let wh = window.window_handle();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    prepare_openspec_parallel_apply_dispatch_ex(
                        &root,
                        &change,
                        &prompt_dir,
                        &business_repos,
                        primary_repo.as_deref(),
                        change_id.as_deref(),
                        &parallel_tasks,
                        has_external_reviewer,
                    )
                })
                .await;
            let _ = wh.update(cx, |_, window, cx| {
                let _ = this.update(cx, |app, cx| match res {
                    Ok((_, short_msg)) => {
                        let Some((target_agent, newly_spawned)) = app
                            .resolve_board_dispatch_terminal(
                                ws_id,
                                BoardDispatchRole::Implementer,
                                &dispatch_choice,
                                window,
                                cx,
                            )
                        else {
                            return;
                        };
                        if newly_spawned {
                            app.active_tab = MainTab::Swarm;
                            app.activate_workspace_terminal(ws_id, Some(target_agent.clone()));
                            let fh =
                                app.ensure_terminal_focus_handle(ws_id, &target_agent, cx);
                            fh.focus(window, cx);
                        }
                        match app
                            .hub
                            .dispatch_human_message(ws_id, &target_agent, short_msg)
                        {
                            Ok(()) => {
                                let _ = app.hub.flow_mark_parallel_tasks_doing(
                                    ws_id,
                                    &wave1_keys,
                                    &target_agent,
                                );
                                app.board_apply_dispatch_state.insert(
                                    ws_id,
                                    OpenSpecDispatchState {
                                        active_phase: Some("apply".to_string()),
                                        target_agent: Some(target_agent.clone()),
                                        dispatched_at: now_unix_i64(),
                                        ..Default::default()
                                    },
                                );
                                let zh_title = app.resolve_change_display_title(
                                    Some(&root_for_title),
                                    &change_for_title,
                                );
                                app.maybe_set_auto_chinese_session_title(
                                    ws_id,
                                    &target_agent,
                                    format!("并行开发 · {zh_title}"),
                                );
                                let mode_txt = if is_multi_repo {
                                    "多仓两级并行开发"
                                } else {
                                    "一键并行开发"
                                };
                                if newly_spawned {
                                    app.set_notice(
                                        false,
                                        format!(
                                            "已自动启动主 Agent @{target_agent} 并派发{mode_txt}（CLI 就绪后自动调度内置 Subagent）"
                                        ),
                                        cx,
                                    );
                                } else {
                                    app.set_notice(
                                        false,
                                        format!(
                                            "已派发{mode_txt}指令给主 Agent @{target_agent}"
                                        ),
                                        cx,
                                    );
                                }
                                cx.notify();
                            }
                            Err(e) => {
                                app.set_notice(true, format!("派发失败: {e:#}"), cx);
                                cx.notify();
                            }
                        }
                    }
                    Err(e) => {
                        app.set_notice(true, format!("构造并行开发指令失败: {e:#}"), cx);
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    pub fn board_dispatch_task(
        &mut self,
        key: String,
        explicit_assignee: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let all_tasks = self.active_flow_tasks(ws_id);
        let Some(task) = all_tasks.iter().find(|t| t.key == key) else {
            self.set_notice(true, format!("未找到任务 #{key}"), cx);
            return;
        };
        if task.status == SwarmTaskStatus::Done {
            self.set_notice(true, format!("任务 #{key} 已完成，无需重复派发"), cx);
            return;
        }
        if is_task_blocked(task, &all_tasks) {
            self.set_notice(
                true,
                format!("任务 #{key} 被前置依赖阻塞（depends_on），请先完成前置任务"),
                cx,
            );
            return;
        }
        let cfg = self.hub.workspace_flow_config(ws_id);
        if cfg.mode == FlowMode::SpecDriven
            && (cfg.spec_root.is_none() || cfg.active_change.is_none())
        {
            self.set_notice(true, "当前工作区尚未绑定 OpenSpec 变更，无法派发规范任务", cx);
            return;
        }
        let prompt_dir = arbiter_home()
            .join("workspaces")
            .join(ws_id.to_string())
            .join("prompts");
        if let Err(e) = fs::create_dir_all(&prompt_dir) {
            self.set_notice(true, format!("无法初始化任务 Prompt 目录: {e}"), cx);
            return;
        }

        let (fallback, newly_spawned) = if let Some(explicit) = explicit_assignee {
            (Some(explicit), false)
        } else {
            let dispatch_choice = self.board_dispatch_session_for(ws_id);
            let Some((agent, spawned)) = self.resolve_board_dispatch_terminal(
                ws_id,
                BoardDispatchRole::Implementer,
                &dispatch_choice,
                window,
                cx,
            ) else {
                return;
            };
            (Some(agent), spawned)
        };
        match self.hub.flow_dispatch_task(ws_id, &key, "user", fallback) {
            Ok(t) => {
                let assignee = t.assignee.as_deref().unwrap_or("-");
                if let Some(ref agent_name) = t.assignee {
                    self.maybe_set_auto_chinese_session_title(
                        ws_id,
                        agent_name,
                        format!("任务 #{} · {}", t.key, t.title),
                    );
                }
                if newly_spawned && t.assignee.is_some() {
                    self.active_tab = MainTab::Swarm;
                    self.activate_workspace_terminal(ws_id, t.assignee.clone());
                    let fh = self.ensure_terminal_focus_handle(ws_id, assignee, cx);
                    fh.focus(window, cx);
                    self.set_notice(
                        false,
                        format!("已自动启动 @{assignee} 并排队派发任务 #{}（CLI 就绪后自动开始）", t.key),
                        cx,
                    );
                } else {
                    self.set_notice(false, format!("已派发任务 #{} -> @{assignee}", t.key), cx);
                }
            }
            Err(e) => self.set_notice(true, format!("派发失败: {e:#}"), cx),
        }
        cx.notify();
    }

    pub fn board_dispatch_group(&mut self, group: String, target: String, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        match self.hub.flow_dispatch_group(ws_id, &group, &target, "user") {
            Ok(cnt) => self.set_notice(
                false,
                format!("已将分组「{group}」共 {cnt} 项就绪任务派发给 @{target}"),
                cx,
            ),
            Err(e) => self.set_notice(true, format!("整组派发失败: {e:#}"), cx),
        }
        cx.notify();
    }

    pub fn board_submit_task(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        match self.hub.flow_submit_task(ws_id, &key, "user", None) {
            Ok(t) => self.set_notice(
                false,
                format!(
                    "任务 #{} 已提交审查{}",
                    t.key,
                    t.reviewer
                        .as_deref()
                        .map(|r| format!("（@{r}）"))
                        .unwrap_or_default()
                ),
                cx,
            ),
            Err(e) => self.set_notice(true, format!("提交审查失败: {e:#}"), cx),
        }
        cx.notify();
    }

    pub fn board_approve_task(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        match self.hub.flow_approve_task(ws_id, &key, "user", None) {
            Ok((t, next_opt)) => {
                self.refresh_openspec_snapshot(cx);
                let extra = next_opt
                    .as_deref()
                    .map(|n| format!("，已自动续派 #{n}"))
                    .unwrap_or_default();
                self.set_notice(false, format!("任务 #{} 已通过并勾选{extra}", t.key), cx);
            }
            Err(e) => self.set_notice(true, format!("验收通过失败: {e:#}"), cx),
        }
        cx.notify();
    }

    /// 检查全状态人工标记完成前的风险提示（未完成依赖 / Doing 执行中 / stale 或需求漂移）
    pub fn manual_complete_risk_reasons(&self, ws_id: WorkspaceId, key: &str) -> Vec<String> {
        let mut reasons = Vec::new();
        let all_tasks = self.active_flow_tasks(ws_id);
        if let Some(task) = all_tasks.iter().find(|t| t.key == key) {
            if is_task_blocked(task, &all_tasks) {
                let pending_deps: Vec<String> = task
                    .depends_on
                    .iter()
                    .filter(|dep| {
                        all_tasks
                            .iter()
                            .find(|t| t.key == **dep)
                            .is_some_and(|t| t.status != SwarmTaskStatus::Done)
                    })
                    .map(|d| format!("#{d}"))
                    .collect();
                if pending_deps.is_empty() {
                    reasons.push("存在未完成前置依赖（depends_on）".to_string());
                } else {
                    reasons.push(format!("存在未完成前置依赖（{}）", pending_deps.join("、")));
                }
            }
            if task.status == SwarmTaskStatus::Doing {
                let owner = task
                    .assignee
                    .as_deref()
                    .map(|a| format!("（@{a}）"))
                    .unwrap_or_default();
                reasons.push(format!("任务正在执行中{owner}"));
            }
            let overlay = self.hub.flow_get_overlay(ws_id);
            let ext_drifted = self.external_proposal_drift.as_ref().is_some_and(|d| {
                d.local_drifted
                    || !d.diff_unified.trim().is_empty()
                    || d.remote_probe.as_ref().is_some_and(|p| {
                        p.behind_count > 0
                            || p.default_branch_behind_count > 0
                            || !p.default_branch_proposal_diff.trim().is_empty()
                    })
            });
            let drifted = arbiter_swarm::is_proposal_design_drifted(&overlay) || ext_drifted;
            if task.stale || drifted {
                reasons.push("需求已变更或任务已标记 stale，待同步后才能恢复自动续派".to_string());
            }
        }
        reasons
    }

    /// 请求人工标记任务完成：无风险直接执行，存在风险时进入轻确认弹窗
    pub fn request_manual_complete_task(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        let reasons = self.manual_complete_risk_reasons(ws_id, &key);
        if reasons.is_empty() {
            self.board_manual_complete_task(key, cx);
        } else {
            self.confirming_manual_complete_task = Some((key, reasons));
            cx.notify();
        }
    }

    pub fn cancel_manual_complete_task(&mut self, cx: &mut Context<Self>) {
        self.confirming_manual_complete_task = None;
        cx.notify();
    }

    /// 执行全状态人工标记任务完成并同步刷新看板与自动续派提示
    pub fn board_manual_complete_task(&mut self, key: String, cx: &mut Context<Self>) {
        self.confirming_manual_complete_task = None;
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        match self.hub.flow_manual_complete_task(ws_id, &key, "user", None) {
            Ok((t, next_opt)) => {
                self.refresh_openspec_snapshot(cx);
                let extra = next_opt
                    .as_deref()
                    .map(|n| format!("，已自动续派 #{n}"))
                    .unwrap_or_default();
                self.set_notice(false, format!("任务 #{} 已人工标记完成并勾选{extra}", t.key), cx);
            }
            Err(e) => self.set_notice(true, format!("人工标记完成失败: {e:#}"), cx),
        }
        cx.notify();
    }

    pub fn board_reject_task_from_ui(
        &mut self,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        let reason = self.board_reject_input.read(cx).value().trim().to_string();
        if reason.is_empty() {
            self.set_notice(true, "请先填写具体打回修改意见", cx);
            return;
        }
        match self.hub.flow_reject_task(ws_id, &key, "user", reason) {
            Ok(t) => {
                self.board_reject_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                self.refresh_openspec_snapshot(cx);
                self.set_notice(
                    false,
                    format!("已打回任务 #{}（第 {} 轮返工）", t.key, t.review_rounds),
                    cx,
                );
            }
            Err(e) => self.set_notice(true, format!("打回失败: {e:#}"), cx),
        }
        cx.notify();
    }

    /// 检查工作区是否处于两段式需求变更探索态且拍板目标仍为在线的原探索会话
    pub fn is_amend_finalize_targeting_online_explore(&self, ws_id: WorkspaceId) -> bool {
        let Some(ds) = self.board_dispatch_state.get(&ws_id) else {
            return false;
        };
        if ds.active_phase.as_deref() != Some("amend_explore") {
            return false;
        }
        let Some(explore_agent) = ds.target_agent.as_deref() else {
            return false;
        };
        if !matches!(
            self.amend_explore_session_choice_for(ws_id),
            BoardSessionChoice::Existing(ref chosen) if chosen == explore_agent
        ) {
            return false;
        }
        self.hub.workspace_terminals(ws_id).into_iter().any(|t| {
            t.is_alive() && t.provider_id != "shell" && t.agent_name == explore_agent
        })
    }

    /// 手动结束/关闭两段式需求变更的只读探索状态横幅
    pub fn dismiss_amend_explore_banner(&mut self, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        if self
            .board_dispatch_state
            .get(&ws_id)
            .and_then(|ds| ds.active_phase.as_deref())
            == Some("amend_explore")
        {
            self.board_dispatch_state.remove(&ws_id);
            self.amend_explore_session_choice = None;
            cx.notify();
        }
    }

    fn maybe_clear_amend_explore_on_proposal_update(
        &mut self,
        ws_id: WorkspaceId,
        disk_version: u32,
        disk_sha256: Option<&str>,
        overlay: &arbiter_swarm::FlowRuntimeOverlay,
    ) {
        let Some(ds) = self.board_dispatch_state.get(&ws_id) else {
            return;
        };
        let cur_ver = overlay.proposal_version.max(disk_version).max(1);
        if amend_explore_proposal_updated(ds, cur_ver, disk_sha256) {
            self.board_dispatch_state.remove(&ws_id);
            if self.active_workspace_id == Some(ws_id) {
                self.amend_explore_session_choice = None;
            }
        }
    }

    pub fn open_amend_requirement_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_all_modals();
        self.amend_modal_view_mode = DiscoveryEditorViewMode::Edit;
        if let Some(ws_id) = self.active_workspace_id
            && let Some(ds) = self.board_dispatch_state.get(&ws_id).cloned()
            && ds.active_phase.as_deref() == Some("amend_explore")
        {
            self.amend_modal_two_phase = true;
            if let Some(summary_path) = ds.explore_summary_path.as_ref()
                && let Ok(summary_content) = fs::read_to_string(summary_path)
                && !summary_content.trim().is_empty()
            {
                let trimmed = summary_content.trim().to_string();
                self.amend_modal_input
                    .update(cx, |i, cx| i.set_value(&trimmed, window, cx));
            }
            if let Some(target_agent) = ds.target_agent.as_deref() {
                let alive = self.hub.workspace_terminals(ws_id).into_iter().any(|t| {
                    t.is_alive() && t.provider_id != "shell" && t.agent_name == target_agent
                });
                if alive {
                    self.amend_explore_session_choice =
                        Some(BoardSessionChoice::Existing(target_agent.to_string()));
                }
            }
        }
        self.amend_draft_has_text = !self
            .amend_modal_input
            .read(cx)
            .value()
            .trim()
            .is_empty();
        self.show_amend_modal = true;
        self.amend_modal_input
            .update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    fn dispatch_amend_explore_internal(
        &mut self,
        reason: String,
        ext_diff: Option<String>,
        close_drift_modal: bool,
        session_choice: Option<BoardSessionChoice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let Some((root, change)) = self.resolve_active_spec_root_and_change(ws_id) else {
            self.set_notice(true, "当前工作区未绑定活跃 OpenSpec 变更", cx);
            return;
        };
        let prop_path = root
            .join("openspec")
            .join("changes")
            .join(&change)
            .join("proposal.md");
        let proposal_content = fs::read_to_string(&prop_path).unwrap_or_default();
        let explore_proposal_sha256 = compute_sha256_hex(&proposal_content);
        let overlay = self.hub.flow_get_overlay(ws_id);
        let explore_proposal_version = overlay
            .proposal_version
            .max(parse_proposal_version_header(&proposal_content).version)
            .max(1);
        let git_diff_stat = self.collect_workspace_git_diff_stat(ws_id);
        let tasks_summary = self.format_tasks_status_summary(ws_id);
        let rev = self.hub.workspace_flow_config(ws_id).revision.max(1);
        let choice = session_choice.unwrap_or_else(|| self.amend_explore_session_choice_for(ws_id));
        let change_clone = change.clone();
        let root_for_title = root.clone();
        let change_for_title = change.clone();
        let wh = window.window_handle();

        if close_drift_modal {
            self.show_external_drift_diff_modal = false;
        } else {
            self.show_amend_modal = false;
        }
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    prepare_openspec_amend_explore_dispatch(
                        Some(&root),
                        &change_clone,
                        rev,
                        &reason,
                        &proposal_content,
                        &git_diff_stat,
                        &tasks_summary,
                        ext_diff.as_deref(),
                    )
                })
                .await;
            let _ = wh.update(cx, |_, window, cx| {
                let _ = this.update(cx, |app, cx| match res {
                    Ok((prompt_path, short_msg)) => {
                        let explore_summary_path = prompt_path
                            .parent()
                            .map(|dir| amend_explore_summary_file_path(dir, &change_for_title, rev));
                        let Some((target_agent, _newly_spawned)) = app
                            .resolve_planner_or_active_non_shell(ws_id, &choice, window, cx)
                        else {
                            return;
                        };
                        match app
                            .hub
                            .dispatch_human_message(ws_id, &target_agent, short_msg)
                        {
                            Ok(()) => {
                                app.active_tab = MainTab::Swarm;
                                app.activate_workspace_terminal(ws_id, Some(target_agent.clone()));
                                let fh = app.ensure_terminal_focus_handle(ws_id, &target_agent, cx);
                                fh.focus(window, cx);
                                app.board_dispatch_state.insert(
                                    ws_id,
                                    OpenSpecDispatchState {
                                        active_phase: Some("amend_explore".to_string()),
                                        target_agent: Some(target_agent.clone()),
                                        dispatched_at: now_unix_i64(),
                                        explore_proposal_version: Some(explore_proposal_version),
                                        explore_proposal_sha256: Some(
                                            explore_proposal_sha256.clone(),
                                        ),
                                        explore_summary_path,
                                    },
                                );
                                app.amend_explore_session_choice =
                                    Some(BoardSessionChoice::Existing(target_agent.clone()));
                                let zh_title = app.resolve_change_display_title(
                                    Some(&root_for_title),
                                    &change_for_title,
                                );
                                app.maybe_set_auto_chinese_session_title(
                                    ws_id,
                                    &target_agent,
                                    format!("影响探索 · {zh_title}"),
                                );
                                app.set_notice(
                                    false,
                                    format!(
                                        "已派发只读需求变更探索给 @{target_agent}，梳理完成后可拍板修订 proposal.md"
                                    ),
                                    cx,
                                );
                            }
                            Err(e) => app.set_notice(true, format!("派发失败: {e:#}"), cx),
                        }
                        cx.notify();
                    }
                    Err(e) => app.set_notice(true, format!("生成影响探索指令失败: {e:#}"), cx),
                });
            });
        })
        .detach();
    }

    /// 两段式需求变更 · 阶段一：派发只读影响探索（不改代码与方案/任务）
    pub fn submit_amend_explore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reason_raw = self.amend_modal_input.read(cx).value().trim().to_string();
        let full_reason =
            compose_brief_with_attachments(&reason_raw, &self.amend_modal_attachments);
        let ext_diff = self
            .external_proposal_drift
            .as_ref()
            .filter(|d| !d.diff_unified.trim().is_empty())
            .map(|d| d.diff_unified.clone());
        if full_reason.is_empty() && ext_diff.is_none() {
            self.set_notice(true, "请先填写需求变更说明或添加参考附件", cx);
            return;
        }
        self.dispatch_amend_explore_internal(full_reason, ext_diff, false, None, window, cx);
    }

    /// 两段式需求变更 · 阶段二：记录内部修订号并派发修订 `proposal.md`（不注入私有注释头，激活 stale 与全员告警，不覆写方案与任务）
    pub fn submit_amend_proposal_only(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let Some((root, change)) = self.resolve_active_spec_root_and_change(ws_id) else {
            self.set_notice(true, "当前工作区未绑定活跃 OpenSpec 变更", cx);
            return;
        };
        let active_explore = self
            .board_dispatch_state
            .get(&ws_id)
            .filter(|ds| ds.active_phase.as_deref() == Some("amend_explore"))
            .cloned();
        let online_explore_target =
            self.amend_modal_two_phase && self.is_amend_finalize_targeting_online_explore(ws_id);
        let explore_summary = active_explore
            .as_ref()
            .and_then(|ds| ds.explore_summary_path.as_ref())
            .and_then(|p| {
                fs::read_to_string(p)
                    .ok()
                    .map(|s| (p.clone(), s.trim().to_string()))
            })
            .filter(|(_, s)| !s.is_empty());

        let reason_raw = self.amend_modal_input.read(cx).value().trim().to_string();
        let mut full_reason =
            compose_brief_with_attachments(&reason_raw, &self.amend_modal_attachments);
        if full_reason.is_empty() {
            if online_explore_target {
                full_reason =
                    "沿用当前探索会话已达成共识的变更方案修订 proposal.md".to_string();
            } else {
                self.set_notice(true, "请先填写需求变更说明", cx);
                return;
            }
        }

        let raw_choice = if active_explore.is_some() || self.amend_modal_two_phase {
            self.amend_explore_session_choice_for(ws_id)
        } else {
            self.board_dispatch_session_for(ws_id)
        };
        let choice = match raw_choice {
            BoardSessionChoice::Existing(ref agent_name) => {
                let alive = self.hub.workspace_terminals(ws_id).into_iter().any(|t| {
                    t.is_alive() && t.provider_id != "shell" && t.agent_name == *agent_name
                });
                if alive {
                    BoardSessionChoice::Existing(agent_name.clone())
                } else {
                    BoardSessionChoice::NewSession(None)
                }
            }
            other => other,
        };
        let dispatch_context = if let Some((summary_path, summary_text)) = &explore_summary
            && !full_reason.contains(summary_text.as_str())
        {
            format!(
                "{full_reason}\n\n## 阶段一探索结论（{}）\n\n{summary_text}",
                summary_path.display()
            )
        } else {
            full_reason.clone()
        };

        let prop_path = root
            .join("openspec")
            .join("changes")
            .join(&change)
            .join("proposal.md");
        let existing_prop = fs::read_to_string(&prop_path).unwrap_or_default();
        let parsed = parse_proposal_version_header(&existing_prop);
        let overlay = self.hub.flow_get_overlay(ws_id);
        let old_ver = overlay.proposal_version.max(parsed.version).max(1);
        let next_ver = old_ver + 1;
        let short_summary = extract_amend_short_summary(&full_reason);
        let date_str = today_ymd();
        let current_prop = if existing_prop.trim().is_empty() {
            let zh_title = extract_chinese_proposal_title(&full_reason, &change);
            let seeded = format!("# {zh_title}\n\n## Why\n\n{full_reason}\n");
            if let Some(parent) = prop_path.parent()
                && let Err(e) = fs::create_dir_all(parent)
            {
                self.set_notice(true, format!("创建变更目录失败: {e}"), cx);
                return;
            }
            if let Err(e) = fs::write(&prop_path, &seeded) {
                self.set_notice(true, format!("写入 proposal.md 失败: {e}"), cx);
                return;
            }
            seeded
        } else {
            existing_prop.clone()
        };

        let rev = match self.hub.flow_amend_requirement_ex(
            ws_id,
            full_reason.clone(),
            "user",
            true,
            Some(next_ver),
        ) {
            Ok(rev) => rev,
            Err(e) => {
                self.set_notice(true, format!("发起需求变更失败: {e:#}"), cx);
                return;
            }
        };

        if overlay.proposal_baseline.is_none() {
            let change_dir = root.join("openspec").join("changes").join(&change);
            let has_design_artifacts = change_dir.join("design.md").is_file()
                || change_dir.join("tasks.md").is_file()
                || change_dir.join("specs").is_dir()
                || change_dir.join("test-plan.md").is_file()
                || change_dir.join("overall-design.md").is_file()
                || self.openspec_snapshot.as_ref().is_some_and(|s| {
                    s.selected_change.as_deref() == Some(change.as_str())
                        && s.artifacts.iter().any(|a| a.id != "proposal" && a.exists)
                });
            if !has_design_artifacts {
                let new_baseline = ProposalBaseline {
                    content_sha256: compute_sha256_hex(&current_prop),
                    version: next_ver,
                    git_commit: read_git_head_short(&root),
                    recorded_at: now_unix_i64(),
                    snapshot_rel_path: String::new(),
                };
                let _ = self
                    .hub
                    .flow_set_proposal_baseline(ws_id, new_baseline, &current_prop);
            } else if !existing_prop.trim().is_empty() {
                let old_baseline = ProposalBaseline {
                    content_sha256: compute_sha256_hex(&existing_prop),
                    version: old_ver,
                    git_commit: read_git_head_short(&root),
                    recorded_at: now_unix_i64(),
                    snapshot_rel_path: String::new(),
                };
                let _ = self
                    .hub
                    .flow_set_proposal_baseline(ws_id, old_baseline, &existing_prop);
            }
        }

        if active_explore.is_some() {
            self.board_dispatch_state.remove(&ws_id);
        }
        self.amend_explore_session_choice = None;
        self.show_amend_modal = false;
        if self.amend_modal_attachments.is_empty() {
            self.discard_uncommitted_amend_draft_dir();
        } else {
            self.active_amend_draft_id = None;
        }
        self.amend_modal_attachments.clear();
        self.amend_modal_view_mode = DiscoveryEditorViewMode::Edit;
        self.attachment_image_preview = None;
        self.amend_modal_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.amend_draft_has_text = false;
        self.check_external_proposal_drift(false, cx);
        self.refresh_openspec_snapshot(cx);
        self.refresh_rail_spec_overview(cx);

        let change_clone = change.clone();
        let root_for_title = root.clone();
        let change_for_title = change.clone();
        let wh = window.window_handle();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    prepare_openspec_proposal_finalize_dispatch(
                        Some(&root),
                        &change_clone,
                        &dispatch_context,
                        &root,
                        next_ver,
                        &short_summary,
                        &date_str,
                    )
                })
                .await;
            let _ = wh.update(cx, |_, window, cx| {
                let _ = this.update(cx, |app, cx| match res {
                    Ok((_, short_msg)) => {
                        if let Some((target_agent, newly_spawned)) = app
                            .resolve_planner_or_active_non_shell(ws_id, &choice, window, cx)
                        {
                            if newly_spawned {
                                app.active_tab = MainTab::Swarm;
                                app.activate_workspace_terminal(ws_id, Some(target_agent.clone()));
                                let fh =
                                    app.ensure_terminal_focus_handle(ws_id, &target_agent, cx);
                                fh.focus(window, cx);
                            }
                            let _ = app
                                .hub
                                .dispatch_human_message(ws_id, &target_agent, short_msg);
                            app.board_dispatch_state.insert(
                                ws_id,
                                OpenSpecDispatchState {
                                    active_phase: Some("proposal".to_string()),
                                    target_agent: Some(target_agent.clone()),
                                    dispatched_at: now_unix_i64(),
                                    ..Default::default()
                                },
                            );
                            let zh_title = app.resolve_change_display_title(
                                Some(&root_for_title),
                                &change_for_title,
                            );
                            app.maybe_set_auto_chinese_session_title(
                                ws_id,
                                &target_agent,
                                format!("需求修订 · {zh_title}"),
                            );
                            app.set_notice(
                                false,
                                format!(
                                    "已升级需求至 v{next_ver} (Rev {rev}) 并标脏进行中任务；已派发 @{target_agent} 完善 proposal.md，请前往「② 方案」增量重算"
                                ),
                                cx,
                            );
                        } else {
                            app.set_notice(
                                false,
                                format!(
                                    "已升级需求至 v{next_ver} (Rev {rev}) 并标脏进行中任务，请前往「② 方案」增量重算"
                                ),
                                cx,
                            );
                        }
                        cx.notify();
                    }
                    Err(e) => {
                        app.set_notice(
                            true,
                            format!("已升级需求至 v{next_ver} (Rev {rev})，生成润色指令失败: {e:#}"),
                            cx,
                        );
                    }
                });
            });
        })
        .detach();
        cx.notify();
    }

    /// 检测外部 OpenSpec 规范仓库（含 Git 远端与本地 SHA-256 基线）对 `proposal.md` 的变更漂移
    pub fn check_external_proposal_drift(&mut self, force_fetch: bool, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            self.external_proposal_drift = None;
            return;
        };
        let cfg = self.hub.workspace_flow_config(ws_id);
        if cfg.mode == FlowMode::Scratch {
            self.external_proposal_drift = None;
            return;
        }
        let Some((spec_root, slug)) = self.resolve_active_spec_root_and_change(ws_id) else {
            self.external_proposal_drift = None;
            return;
        };

        let prev_drift = self
            .external_proposal_drift
            .as_ref()
            .filter(|d| d.change_slug == slug && same_normalized_path(&d.spec_root, &spec_root))
            .cloned();
        let prev_remote_probe = prev_drift.as_ref().and_then(|d| d.remote_probe.clone());

        let prop_path = spec_root
            .join("openspec")
            .join("changes")
            .join(&slug)
            .join("proposal.md");
        let (
            local_drifted,
            baseline_version,
            current_version,
            diff_unified,
            added_lines,
            removed_lines,
            mut diff_source_label,
        ) = if let Ok(content) = fs::read_to_string(&prop_path) {
            let sha = compute_sha256_hex(&content);
            let vinfo = parse_proposal_version_header(&content);
            let overlay = self.hub.flow_get_overlay(ws_id);
            self.maybe_clear_amend_explore_on_proposal_update(
                ws_id,
                vinfo.version,
                Some(&sha),
                &overlay,
            );
            if let Some(baseline) = overlay.proposal_baseline {
                if baseline.content_sha256 != sha {
                    let old_snap = self
                        .hub
                        .flow_read_proposal_baseline_snapshot(ws_id)
                        .unwrap_or_default();
                    let diff = compute_proposal_line_diff(&old_snap, &content);
                    let cur_ver = overlay
                        .proposal_version
                        .max(vinfo.version)
                        .max(baseline.version);
                    let summary = if cur_ver > baseline.version {
                        format!(
                            "规范仓 proposal.md 与基线不一致（v{} → v{}，+{} / -{} 行）",
                            baseline.version, cur_ver, diff.added, diff.removed
                        )
                    } else {
                        format!(
                            "规范仓 proposal.md 与基线不一致（+{} / -{} 行）",
                            diff.added, diff.removed
                        )
                    };
                    if let Ok(newly_alerted) = self.hub.flow_mark_proposal_content_drifted(
                        ws_id,
                        &sha,
                        cur_ver,
                        Some(&summary),
                    ) && newly_alerted
                    {
                        self.set_notice(
                            false,
                            format!(
                                "检测到需求 `{slug}` 发生变更（v{} → v{cur_ver}），已标记关联任务待同步并通知终端",
                                baseline.version
                            ),
                            cx,
                        );
                    }
                    (
                        true,
                        baseline.version,
                        cur_ver,
                        diff.unified,
                        diff.added,
                        diff.removed,
                        "SpecHub 基线".to_string(),
                    )
                } else {
                    let ver = overlay
                        .proposal_version
                        .max(baseline.version)
                        .max(vinfo.version)
                        .max(1);
                    if overlay.design_sync_in_progress {
                        let prev_drifted = prev_drift
                            .as_ref()
                            .map(|d| d.local_drifted)
                            .unwrap_or(overlay.proposal_content_drifted);
                        (
                            prev_drifted,
                            baseline.version,
                            ver,
                            prev_drift
                                .as_ref()
                                .map(|d| d.diff_unified.clone())
                                .unwrap_or_default(),
                            prev_drift.as_ref().map(|d| d.added_lines).unwrap_or(0),
                            prev_drift.as_ref().map(|d| d.removed_lines).unwrap_or(0),
                            prev_drift
                                .as_ref()
                                .map(|d| d.diff_source_label.clone())
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| "SpecHub 基线".to_string()),
                        )
                    } else {
                        (
                            false,
                            baseline.version,
                            ver,
                            String::new(),
                            0,
                            0,
                            "SpecHub 基线".to_string(),
                        )
                    }
                }
            } else {
                let (mut biz_repos, change_id) =
                    self.collect_active_business_repos_and_change_id(ws_id);
                let primary_name = self.active_workspace().and_then(|w| {
                    w.worktree_spec()
                        .and_then(|s| s.resolved_primary_repo())
                        .map(|r| r.to_string())
                });
                if let Some(pname) = primary_name.as_deref()
                    && let Some(idx) = biz_repos.iter().position(|(n, _)| n == pname)
                    && idx > 0
                {
                    let item = biz_repos.remove(idx);
                    biz_repos.insert(0, item);
                }
                let biz_copy = biz_repos.iter().find_map(|(_, repo_path)| {
                    let sub_dir =
                        find_subrepo_change_dir(repo_path, &slug, change_id.as_deref())?;
                    let sub_prop = sub_dir.join("proposal.md");
                    if sub_prop.is_file() && !same_normalized_path(&sub_prop, &prop_path) {
                        fs::read_to_string(&sub_prop)
                            .ok()
                            .map(|text| (sub_dir, text))
                    } else {
                        None
                    }
                });
                let spec_change_dir = spec_root.join("openspec").join("changes").join(&slug);
                let dir_has_plan = |d: &Path| {
                    d.join("design.md").is_file()
                        || d.join("tasks.md").is_file()
                        || d.join("specs").is_dir()
                        || d.join("test-plan.md").is_file()
                        || d.join("overall-design.md").is_file()
                };
                if let Some((sub_dir, sub_content)) = biz_copy
                    && (dir_has_plan(&spec_change_dir) || dir_has_plan(&sub_dir))
                {
                    let sub_sha = compute_sha256_hex(&sub_content);
                    let sub_ver = overlay
                        .proposal_version
                        .max(parse_proposal_version_header(&sub_content).version)
                        .max(1);
                    let bl = ProposalBaseline {
                        content_sha256: sub_sha.clone(),
                        version: sub_ver,
                        git_commit: read_git_head_short(&spec_root),
                        recorded_at: now_unix_i64(),
                        snapshot_rel_path: String::new(),
                    };
                    let _ = self.hub.flow_set_proposal_baseline(ws_id, bl, &sub_content);
                    if sub_sha != sha {
                        let diff = compute_proposal_line_diff(&sub_content, &content);
                        let cur_ver = overlay.proposal_version.max(vinfo.version).max(sub_ver);
                        let summary = format!(
                            "规范仓 proposal.md 与业务仓副本不一致（v{sub_ver} → v{cur_ver}，+{} / -{} 行）",
                            diff.added, diff.removed
                        );
                        if let Ok(newly_alerted) = self.hub.flow_mark_proposal_content_drifted(
                            ws_id,
                            &sha,
                            cur_ver,
                            Some(&summary),
                        ) && newly_alerted
                        {
                            self.set_notice(
                                false,
                                format!(
                                    "检测到需求 `{slug}` 与业务仓副本存在差异，已标记关联任务待同步并通知终端"
                                ),
                                cx,
                            );
                        }
                        (
                            true,
                            sub_ver,
                            cur_ver,
                            diff.unified,
                            diff.added,
                            diff.removed,
                            "业务仓副本".to_string(),
                        )
                    } else {
                        (
                            overlay.proposal_content_drifted,
                            sub_ver,
                            overlay.proposal_version.max(vinfo.version).max(sub_ver),
                            String::new(),
                            0,
                            0,
                            "业务仓副本".to_string(),
                        )
                    }
                } else {
                    let init_ver = overlay.proposal_version.max(vinfo.version).max(1);
                    let bl = ProposalBaseline {
                        content_sha256: sha,
                        version: init_ver,
                        git_commit: read_git_head_short(&spec_root),
                        recorded_at: now_unix_i64(),
                        snapshot_rel_path: String::new(),
                    };
                    let _ = self.hub.flow_set_proposal_baseline(ws_id, bl, &content);
                    (
                        overlay.proposal_content_drifted,
                        init_ver,
                        init_ver,
                        String::new(),
                        0,
                        0,
                        "SpecHub 基线".to_string(),
                    )
                }
            }
        } else {
            let overlay = self.hub.flow_get_overlay(ws_id);
            self.maybe_clear_amend_explore_on_proposal_update(ws_id, 1, None, &overlay);
            (
                false,
                1,
                1,
                String::new(),
                0,
                0,
                "SpecHub 基线".to_string(),
            )
        };

        if diff_unified.trim().is_empty()
            && let Some(probe) = prev_remote_probe.as_ref()
            && (!probe.default_branch_proposal_diff.trim().is_empty()
                || probe.default_branch_behind_count > 0)
            && let Some(ref dref) = probe.default_branch_ref
        {
            diff_source_label = format!("远端默认分支 {dref}");
        }

        self.external_proposal_drift = Some(ExternalProposalDriftState {
            change_slug: slug.clone(),
            spec_root: spec_root.clone(),
            local_drifted,
            remote_probe: prev_remote_probe,
            baseline_version,
            current_version,
            diff_unified,
            added_lines,
            removed_lines,
            diff_source_label,
            checked_at: now_unix_i64(),
        });

        if !self.external_drift_probing {
            self.external_drift_probing = true;
            let sr_clone = spec_root.clone();
            let slug_clone = slug.clone();
            cx.spawn(async move |this, cx| {
                let probe = cx
                    .background_executor()
                    .spawn(async move {
                        probe_spec_repo_remote_proposal(&sr_clone, &slug_clone, force_fetch)
                    })
                    .await;
                let _ = this.update(cx, |app, cx| {
                    app.external_drift_probing = false;
                    if app.active_workspace_id == Some(ws_id)
                        && let Some(state) = app.external_proposal_drift.as_mut()
                        && state.change_slug == slug
                        && same_normalized_path(&state.spec_root, &spec_root)
                    {
                        if state.diff_unified.trim().is_empty()
                            && (!probe.default_branch_proposal_diff.trim().is_empty()
                                || probe.default_branch_behind_count > 0)
                            && let Some(ref dref) = probe.default_branch_ref
                        {
                            state.diff_source_label = format!("远端默认分支 {dref}");
                        }
                        state.remote_probe = Some(probe);
                        state.checked_at = now_unix_i64();
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// 在工作树干净时安全执行 `git pull --ff-only`，拉取后自动检查漂移并弹出 Diff 预览
    pub fn safe_pull_external_spec_repo(&mut self, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let Some((spec_root, _slug)) = self
            .external_proposal_drift
            .as_ref()
            .map(|d| (d.spec_root.clone(), d.change_slug.clone()))
            .or_else(|| self.resolve_active_spec_root_and_change(ws_id))
        else {
            self.set_notice(true, "当前工作区未绑定活跃 OpenSpec 规范仓库", cx);
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { safe_ff_pull_spec_repo(&spec_root) })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.active_workspace_id != Some(ws_id) {
                    return;
                }
                match res {
                    Ok(msg) => {
                        app.refresh_openspec_snapshot(cx);
                        app.check_external_proposal_drift(false, cx);
                        app.show_external_drift_diff_modal = true;
                        let tip = if msg.trim().is_empty() {
                            "已安全拉取规范仓库最新变更".to_string()
                        } else {
                            format!("已安全拉取规范仓库: {msg}")
                        };
                        app.set_notice(false, tip, cx);
                    }
                    Err(e) => {
                        app.set_notice(true, format!("{e:#}"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 基于外部 OpenSpec 规范仓漂移 Diff 派发只读影响探索
    fn external_drift_explore_impl(
        &mut self,
        session_choice: Option<BoardSessionChoice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let Some((spec_root, slug)) = self.resolve_active_spec_root_and_change(ws_id) else {
            self.set_notice(true, "当前工作区未绑定活跃 OpenSpec 变更", cx);
            return;
        };
        let prop_path = spec_root
            .join("openspec")
            .join("changes")
            .join(&slug)
            .join("proposal.md");
        let proposal_content = fs::read_to_string(&prop_path).unwrap_or_default();

        let ext_diff = self
            .external_proposal_drift
            .as_ref()
            .filter(|d| !d.diff_unified.trim().is_empty())
            .map(|d| d.diff_unified.clone())
            .or_else(|| {
                let old_snap = self
                    .hub
                    .flow_read_proposal_baseline_snapshot(ws_id)
                    .unwrap_or_default();
                let d = compute_proposal_line_diff(&old_snap, &proposal_content);
                (!d.unified.trim().is_empty()).then_some(d.unified)
            })
            .or_else(|| {
                self.external_proposal_drift
                    .as_ref()
                    .and_then(|d| d.remote_probe.as_ref())
                    .filter(|p| !p.default_branch_proposal_diff.trim().is_empty())
                    .map(|p| p.default_branch_proposal_diff.clone())
            });

        let remote_hint = self
            .external_proposal_drift
            .as_ref()
            .and_then(|d| d.remote_probe.as_ref())
            .map(|p| {
                if !p.remote_commits.is_empty() {
                    format!("\n\n远端待拉取提交：\n{}", p.remote_commits.join("\n"))
                } else if !p.default_branch_commits.is_empty() {
                    let branch = p.default_branch_ref.as_deref().unwrap_or("默认分支");
                    format!(
                        "\n\n远端 {branch} 最新提交：\n{}",
                        p.default_branch_commits.join("\n")
                    )
                } else {
                    String::new()
                }
            })
            .unwrap_or_default();
        let reason = format!(
            "外部 OpenSpec 规范仓库发生需求变更，请结合基线 Diff 与现网代码/已完成任务执行只读影响探索。{remote_hint}"
        );
        self.dispatch_amend_explore_internal(reason, ext_diff, true, session_choice, window, cx);
    }

    pub fn start_external_drift_explore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.external_drift_explore_impl(None, window, cx);
    }

    pub fn trigger_external_drift_explore_with_choice(
        &mut self,
        choice: BoardSessionChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.amend_explore_session_choice = Some(choice.clone());
        self.external_drift_explore_impl(Some(choice), window, cx);
    }

    /// 人工确认技术方案与任务已与最新需求同步（调用后端 `flow_sync_design_from_disk` 闭合漂移与 `stale`）
    pub fn confirm_mark_design_synced(&mut self, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        match self.hub.flow_sync_design_from_disk(ws_id, "user") {
            Ok(ver) => {
                self.external_proposal_drift = None;
                self.show_external_drift_diff_modal = false;
                if let Some(ds) = self.board_dispatch_state.get_mut(&ws_id)
                    && matches!(
                        ds.active_phase.as_deref(),
                        Some(
                            "incremental_recompute"
                                | "plan_bundle"
                                | "design"
                                | "specs"
                                | "tasks"
                                | "test-plan"
                                | "overall-design"
                        )
                    )
                {
                    ds.active_phase = None;
                }
                self.refresh_openspec_snapshot(cx);
                self.refresh_rail_spec_overview(cx);
                self.set_notice(
                    false,
                    format!("已标记技术方案与任务同步至 v{ver}，漂移与陈旧标记已清除"),
                    cx,
                );
            }
            Err(e) => {
                self.set_notice(true, format!("标记方案同步失败: {e:#}"), cx);
            }
        }
        cx.notify();
    }

    /// 记录看板阶段流转事件至 `FlowRuntimeOverlay.stage_history`
    pub fn record_stage_flow_event(
        &mut self,
        stage: &str,
        from_step: u8,
        to_step: u8,
        kind: StageFlowKind,
        note: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let event = StageFlowEvent {
            timestamp: 0,
            stage: stage.to_string(),
            from_step,
            to_step,
            kind,
            actor: "user".to_string(),
            note: note.into(),
        };
        if let Err(e) = self.hub.flow_record_stage_event(ws_id, event) {
            self.set_notice(true, format!("记录阶段流转事件失败: {e:#}"), cx);
        }
        cx.notify();
    }

    /// 非破坏性软回退（② 方案）：撤销「已同步」状态并重新标脏退回「① 对齐需求基线」
    pub fn rollback_design_mark_dirty(&mut self, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        match self.hub.flow_mark_design_dirty_rollback(ws_id, "user", None) {
            Ok(()) => {
                self.stage_action_menu_open = false;
                self.board_design_regen_menu_open = false;
                if let Some(ds) = self.board_dispatch_state.get_mut(&ws_id)
                    && matches!(
                        ds.active_phase.as_deref(),
                        Some(
                            "incremental_recompute"
                                | "plan_bundle"
                                | "design"
                                | "specs"
                                | "tasks"
                                | "test-plan"
                                | "overall-design"
                        )
                    )
                {
                    ds.active_phase = None;
                }
                self.refresh_openspec_snapshot(cx);
                self.refresh_rail_spec_overview(cx);
                self.set_notice(false, "已撤销方案同步状态并重新标脏，退回对齐需求基线", cx);
            }
            Err(e) => {
                self.set_notice(true, format!("撤销方案同步状态失败: {e:#}"), cx);
            }
        }
        cx.notify();
    }

    /// 设置或清除「② 方案」挑刺审查版本号（`None` 时退回重新挑刺审查）
    pub fn set_design_critic_reviewed(&mut self, version: Option<u32>, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        match self
            .hub
            .flow_set_design_critic_reviewed(ws_id, version, "user", None)
        {
            Ok(()) => {
                self.stage_action_menu_open = false;
                if version.is_none()
                    && self
                        .board_dispatch_state
                        .get(&ws_id)
                        .and_then(|ds| ds.active_phase.as_deref())
                        == Some("critic")
                {
                    self.board_dispatch_state.remove(&ws_id);
                }
                self.refresh_openspec_snapshot(cx);
                self.refresh_rail_spec_overview(cx);
                let msg = match version {
                    Some(v) => format!("已确认方案挑刺审查通过（v{v}）"),
                    None => "已清除挑刺审查标记，退回重新挑刺审查".to_string(),
                };
                self.set_notice(false, msg, cx);
            }
            Err(e) => {
                self.set_notice(true, format!("更新挑刺审查状态失败: {e:#}"), cx);
            }
        }
        cx.notify();
    }

    /// 非破坏性软回退（② 方案）：中止卡住的方案同步/生成状态标记
    pub fn abort_design_sync_in_progress(&mut self, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        match self.hub.flow_set_design_sync_in_progress(ws_id, false) {
            Ok(()) => {
                self.stage_action_menu_open = false;
                if let Some(ds) = self.board_dispatch_state.get_mut(&ws_id)
                    && matches!(
                        ds.active_phase.as_deref(),
                        Some(
                            "incremental_recompute"
                                | "plan_bundle"
                                | "design"
                                | "specs"
                                | "tasks"
                                | "test-plan"
                                | "overall-design"
                                | "critic"
                        )
                    )
                {
                    ds.active_phase = None;
                }
                let _ = self.hub.flow_record_stage_event(
                    ws_id,
                    StageFlowEvent {
                        timestamp: 0,
                        stage: "design".to_string(),
                        from_step: 2,
                        to_step: 1,
                        kind: StageFlowKind::Rollback,
                        actor: "user".to_string(),
                        note: "中止卡住的方案同步/生成状态".to_string(),
                    },
                );
                self.refresh_openspec_snapshot(cx);
                self.refresh_rail_spec_overview(cx);
                self.set_notice(false, "已中止方案同步进行中状态", cx);
            }
            Err(e) => {
                self.set_notice(true, format!("中止方案同步状态失败: {e:#}"), cx);
            }
        }
        cx.notify();
    }

    /// 打开「Proposal 基线快照恢复」二次确认框，计算与当前磁盘 `proposal.md` 的行级差异
    pub fn open_baseline_restore_confirm(&mut self, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let overlay = self.hub.flow_get_overlay(ws_id);
        let Some(baseline) = overlay.proposal_baseline.as_ref() else {
            self.set_notice(true, "当前变更尚未记录 Proposal 基线快照", cx);
            return;
        };
        let Some(snapshot_content) = self.hub.flow_read_proposal_baseline_snapshot(ws_id) else {
            self.set_notice(true, "未找到可用的 Proposal 基线快照文件", cx);
            return;
        };
        let Some((root, change)) = self.resolve_active_spec_root_and_change(ws_id) else {
            self.set_notice(true, "当前工作区未绑定活跃 OpenSpec 变更", cx);
            return;
        };
        let prop_path = root
            .join("openspec")
            .join("changes")
            .join(&change)
            .join("proposal.md");
        let current_content = fs::read_to_string(&prop_path).unwrap_or_default();
        let diff = compute_proposal_line_diff(&snapshot_content, &current_content);
        let current_ver = overlay
            .proposal_version
            .max(parse_proposal_version_header(&current_content).version)
            .max(1);
        let preview = BaselineRestorePreview {
            change_slug: change,
            baseline_version: baseline.version.max(1),
            current_version: current_ver,
            added_lines: diff.added,
            removed_lines: diff.removed,
            diff_unified: diff.unified,
        };
        self.close_all_modals();
        self.baseline_restore_preview = Some(preview);
        self.show_baseline_restore_confirm = true;
        cx.notify();
    }

    /// 关闭「Proposal 基线快照恢复」二次确认框
    pub fn close_baseline_restore_confirm(&mut self, cx: &mut Context<Self>) {
        self.show_baseline_restore_confirm = false;
        self.baseline_restore_preview = None;
        cx.notify();
    }

    /// 确认恢复 Proposal 基线快照至磁盘 `proposal.md` 并对齐基线/清除漂移
    pub fn confirm_restore_proposal_baseline_snapshot(&mut self, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        match self
            .hub
            .flow_restore_proposal_baseline_snapshot(ws_id, "user", None)
        {
            Ok(ver) => {
                self.show_baseline_restore_confirm = false;
                self.baseline_restore_preview = None;
                self.external_proposal_drift = None;
                self.show_external_drift_diff_modal = false;
                self.stage_action_menu_open = false;
                if self
                    .board_dispatch_state
                    .get(&ws_id)
                    .and_then(|ds| ds.active_phase.as_deref())
                    == Some("amend_explore")
                {
                    self.board_dispatch_state.remove(&ws_id);
                    self.amend_explore_session_choice = None;
                }
                self.refresh_openspec_snapshot(cx);
                self.refresh_rail_spec_overview(cx);
                self.refresh_diffs(cx);
                self.set_notice(false, format!("已恢复 proposal.md 至基线快照 v{ver}"), cx);
            }
            Err(e) => {
                self.set_notice(true, format!("恢复基线快照失败: {e:#}"), cx);
            }
        }
        cx.notify();
    }

    /// 非破坏性软回退（① 需求）：取消进行中的需求探索/提案派发态并记录流转历史
    pub fn cancel_requirement_explore(&mut self, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let active_phase = self
            .board_dispatch_state
            .get(&ws_id)
            .and_then(|ds| ds.active_phase.clone());
        if matches!(
            active_phase.as_deref(),
            Some("amend_explore" | "proposal_finalize")
        ) {
            self.board_dispatch_state.remove(&ws_id);
            self.amend_explore_session_choice = None;
            self.stage_action_menu_open = false;
            let _ = self.hub.flow_record_stage_event(
                ws_id,
                StageFlowEvent {
                    timestamp: 0,
                    stage: "requirement".to_string(),
                    from_step: 1,
                    to_step: 2,
                    kind: StageFlowKind::Rollback,
                    actor: "user".to_string(),
                    note: "取消进行中的需求探索/定稿派发".to_string(),
                },
            );
            self.set_notice(false, "已取消进行中的需求探索状态", cx);
        } else {
            self.stage_action_menu_open = false;
        }
        cx.notify();
    }

    /// 非破坏性软回退（① 需求）：从已定稿退回修改或发起需求变更修订
    pub fn reopen_requirement_for_amend(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stage_action_menu_open = false;
        self.open_amend_requirement_modal(window, cx);
    }

    /// 从远端默认分支安全同步最新 `proposal.md` 单文件至本地规范仓，并可选紧接增量重算方案与任务
    pub fn sync_proposal_from_default_branch_and_recompute(
        &mut self,
        recompute_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let Some((spec_root, slug, git_ref)) = self.external_proposal_drift.as_ref().and_then(|d| {
            let r = d
                .remote_probe
                .as_ref()
                .and_then(|p| p.default_branch_ref.clone())?;
            Some((d.spec_root.clone(), d.change_slug.clone(), r))
        }) else {
            self.set_notice(true, "未检测到远端默认分支的 proposal.md 变更", cx);
            return;
        };
        match sync_proposal_from_git_ref(&spec_root, &slug, &git_ref) {
            Ok(new_content) => {
                let new_sha = compute_sha256_hex(&new_content);
                let vinfo = parse_proposal_version_header(&new_content);
                let overlay = self.hub.flow_get_overlay(ws_id);
                let cur_ver = vinfo.version.max(overlay.proposal_version).max(1);
                let summary = format!("已从 {git_ref} 安全同步最新 proposal.md（v{cur_ver}）");
                let _ = self.hub.flow_mark_proposal_content_drifted(
                    ws_id,
                    &new_sha,
                    cur_ver,
                    Some(&summary),
                );
                self.show_external_drift_diff_modal = false;
                if let Some(d) = self.external_proposal_drift.as_mut() {
                    d.remote_probe = None;
                }
                self.check_external_proposal_drift(false, cx);
                self.refresh_openspec_snapshot(cx);
                self.refresh_rail_spec_overview(cx);
                if recompute_after {
                    self.trigger_incremental_design_recompute(window, cx);
                } else {
                    self.set_notice(
                        false,
                        format!("已从 {git_ref} 安全同步最新 proposal.md（v{cur_ver}），请前往「② 方案」增量重算"),
                        cx,
                    );
                }
            }
            Err(e) => {
                self.set_notice(true, format!("{e:#}"), cx);
            }
        }
        cx.notify();
    }

    pub fn board_reopen_task(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        match self.hub.flow_reopen_task(ws_id, &key, "user", None) {
            Ok(t) => {
                self.refresh_openspec_snapshot(cx);
                self.refresh_rail_spec_overview(cx);
                self.set_notice(false, format!("已将任务 #{} 重开回待办", t.key), cx);
            }
            Err(e) => self.set_notice(true, format!("重开任务失败: {e:#}"), cx),
        }
        cx.notify();
    }

    pub fn active_discovery_history(&self) -> &[DiscoveryRecord] {
        let Some(ws_id) = self.active_workspace_id else {
            return &[];
        };
        self.board_discovery_history
            .get(&ws_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn reload_discovery_records_for_active_ws(&mut self) {
        if let Some(ws_id) = self.active_workspace_id {
            self.board_discovery_history
                .insert(ws_id, load_discovery_history_disk(ws_id));
        }
    }

    pub fn ensure_discovery_history_loaded(&mut self, ws_id: WorkspaceId) {
        self.board_discovery_history
            .entry(ws_id)
            .or_insert_with(|| load_discovery_history_disk(ws_id));
    }

    pub fn discovery_prompts_root(ws_id: WorkspaceId) -> PathBuf {
        arbiter_home()
            .join("workspaces")
            .join(ws_id.to_string())
            .join("prompts")
    }

    pub fn ensure_active_discovery_draft_dir(&mut self, ws_id: WorkspaceId) -> Option<PathBuf> {
        let root = Self::discovery_prompts_root(ws_id);
        if let Some(ref id) = self.active_discovery_draft_id {
            let dir = root.join(discovery_dir_name_for_id(id));
            if fs::create_dir_all(&dir).is_ok() {
                return Some(dir);
            }
            return None;
        }
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let mut candidate_id = format!("disc-{ts}");
        let mut dir = root.join(discovery_dir_name_for_id(&candidate_id));
        let mut seq = 1u32;
        while dir.symlink_metadata().is_ok() {
            candidate_id = format!("disc-{ts}-{seq}");
            dir = root.join(discovery_dir_name_for_id(&candidate_id));
            seq += 1;
        }
        if fs::create_dir_all(&dir).is_err() {
            return None;
        }
        self.active_discovery_draft_id = Some(candidate_id);
        Some(dir)
    }

    pub fn discard_uncommitted_discovery_draft_dir(&mut self) {
        let Some(draft_id) = self.active_discovery_draft_id.take() else {
            return;
        };
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        let committed = self
            .board_discovery_history
            .get(&ws_id)
            .is_some_and(|list| list.iter().any(|r| r.id == draft_id))
            || load_discovery_history_disk(ws_id)
                .iter()
                .any(|r| r.id == draft_id);
        if committed {
            return;
        }
        let root = Self::discovery_prompts_root(ws_id);
        let candidate = root.join(discovery_dir_name_for_id(&draft_id));
        remove_discovery_dir_checked(&root, &candidate);
    }

    pub fn ensure_active_amend_draft_dir(&mut self, ws_id: WorkspaceId) -> Option<PathBuf> {
        let root = Self::discovery_prompts_root(ws_id);
        if let Some(ref id) = self.active_amend_draft_id {
            let dir = root.join(id);
            if fs::create_dir_all(&dir).is_ok() {
                return Some(dir);
            }
            return None;
        }
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let mut candidate_id = format!("amend-{ts}");
        let mut dir = root.join(&candidate_id);
        let mut seq = 1u32;
        while dir.symlink_metadata().is_ok() {
            candidate_id = format!("amend-{ts}-{seq}");
            dir = root.join(&candidate_id);
            seq += 1;
        }
        if fs::create_dir_all(&dir).is_err() {
            return None;
        }
        self.active_amend_draft_id = Some(candidate_id);
        Some(dir)
    }

    pub fn discard_uncommitted_amend_draft_dir(&mut self) {
        let Some(draft_id) = self.active_amend_draft_id.take() else {
            return;
        };
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        let root = Self::discovery_prompts_root(ws_id);
        let candidate = root.join(&draft_id);
        remove_amend_dir_checked(&root, &candidate);
    }

    fn ensure_brief_draft_dir(&mut self, is_discovery: bool, ws_id: WorkspaceId) -> Option<PathBuf> {
        if is_discovery {
            self.ensure_active_discovery_draft_dir(ws_id)
        } else {
            self.ensure_active_amend_draft_dir(ws_id)
        }
    }

    pub fn copy_or_link_brief_attachment(
        &mut self,
        is_discovery: bool,
        src: &Path,
    ) -> anyhow::Result<(PathBuf, bool)> {
        const MAX_COPY_BYTES: u64 = 20 * 1024 * 1024;
        let meta = fs::metadata(src)
            .map_err(|e| anyhow::anyhow!("读取附件失败 {}: {e}", src.display()))?;
        if !meta.is_file() || meta.len() > MAX_COPY_BYTES {
            return Ok((src.to_path_buf(), false));
        }
        let Some(ws_id) = self.active_workspace_id else {
            return Ok((src.to_path_buf(), false));
        };
        let Some(draft_dir) = self.ensure_brief_draft_dir(is_discovery, ws_id) else {
            return Err(anyhow::anyhow!("创建草稿附件目录失败"));
        };
        if src.parent() == Some(draft_dir.as_path()) {
            return Ok((src.to_path_buf(), false));
        }
        let stem = src
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("attachment");
        let ext = src.extension().and_then(|s| s.to_str());
        let needs_sips_png = cfg!(target_os = "macos")
            && ext.is_some_and(|e| {
                matches!(
                    e.to_ascii_lowercase().as_str(),
                    "heic" | "heif" | "tiff" | "tif"
                )
            });
        if needs_sips_png {
            let mut dst_png = draft_dir.join(format!("{stem}.png"));
            let mut idx = 1usize;
            while dst_png.symlink_metadata().is_ok() {
                dst_png = draft_dir.join(format!("{stem}-{idx}.png"));
                idx += 1;
            }
            if let Ok(out) = Command::new("/usr/bin/sips")
                .args(["-s", "format", "png"])
                .arg(src)
                .arg("--out")
                .arg(&dst_png)
                .output()
                && out.status.success()
                && dst_png.is_file()
            {
                return Ok((dst_png, true));
            }
        }
        let make_name = |idx: Option<usize>| -> String {
            match (idx, ext) {
                (None, Some(e)) => format!("{stem}.{e}"),
                (None, None) => stem.to_string(),
                (Some(i), Some(e)) => format!("{stem}-{i}.{e}"),
                (Some(i), None) => format!("{stem}-{i}"),
            }
        };
        let mut dst = draft_dir.join(make_name(None));
        let mut idx = 1usize;
        while dst.symlink_metadata().is_ok() {
            dst = draft_dir.join(make_name(Some(idx)));
            idx += 1;
        }
        fs::copy(src, &dst)
            .map_err(|e| anyhow::anyhow!("拷贝附件失败 {}: {e}", src.display()))?;
        Ok((dst, true))
    }

    pub fn save_brief_clipboard_image(
        &mut self,
        is_discovery: bool,
        image: &Image,
    ) -> anyhow::Result<PathBuf> {
        if image.bytes.is_empty() {
            return Err(anyhow::anyhow!("剪贴板图片内容为空"));
        }
        let Some(ws_id) = self.active_workspace_id else {
            return Err(anyhow::anyhow!("请先选择工作区"));
        };
        let Some(draft_dir) = self.ensure_brief_draft_dir(is_discovery, ws_id) else {
            return Err(anyhow::anyhow!("创建草稿附件目录失败"));
        };
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let ext = image.format.extension();
        let mut idx = 1usize;
        let mut dst = draft_dir.join(format!("paste-{ts}-{idx}.png"));
        while dst.symlink_metadata().is_ok()
            || draft_dir
                .join(format!("paste-{ts}-{idx}.{ext}"))
                .symlink_metadata()
                .is_ok()
        {
            idx += 1;
            dst = draft_dir.join(format!("paste-{ts}-{idx}.png"));
        }

        if image.format == ImageFormat::Png {
            fs::write(&dst, &image.bytes)?;
            return Ok(dst);
        }

        let raw_path = draft_dir.join(format!("paste-{ts}-{idx}.{ext}"));
        fs::write(&raw_path, &image.bytes)?;
        if cfg!(target_os = "macos")
            && matches!(
                image.format,
                ImageFormat::Tiff | ImageFormat::Bmp | ImageFormat::Ico | ImageFormat::Pnm
            )
            && let Ok(out) = Command::new("/usr/bin/sips")
                .args(["-s", "format", "png"])
                .arg(&raw_path)
                .arg("--out")
                .arg(&dst)
                .output()
            && out.status.success()
            && dst.is_file()
        {
            let _ = fs::remove_file(&raw_path);
            return Ok(dst);
        }
        Ok(raw_path)
    }

    #[cfg(target_os = "macos")]
    fn try_extract_macos_pasteboard_image(
        &mut self,
        is_discovery: bool,
    ) -> anyhow::Result<Option<PathBuf>> {
        let Some(ws_id) = self.active_workspace_id else {
            return Ok(None);
        };
        let Some(draft_dir) = self.ensure_brief_draft_dir(is_discovery, ws_id) else {
            return Err(anyhow::anyhow!("创建草稿附件目录失败"));
        };
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let mut idx = 1usize;
        let mut dst_png = draft_dir.join(format!("paste-{ts}-{idx}.png"));
        let mut raw_tiff = draft_dir.join(format!("paste-{ts}-{idx}.tiff"));
        while dst_png.symlink_metadata().is_ok() || raw_tiff.symlink_metadata().is_ok() {
            idx += 1;
            dst_png = draft_dir.join(format!("paste-{ts}-{idx}.png"));
            raw_tiff = draft_dir.join(format!("paste-{ts}-{idx}.tiff"));
        }
        const JXA_PASTEBOARD_IMAGE: &str = r#"function run(argv) {
  ObjC.import("AppKit");
  var pb = $.NSPasteboard.generalPasteboard;
  var png = pb.dataForType("public.png");
  if (png && !png.isNil() && png.length > 0) {
    png.writeToFileAtomically($(argv[0]), true);
    return "png";
  }
  var tiff = pb.dataForType("public.tiff");
  if (tiff && !tiff.isNil() && tiff.length > 0) {
    tiff.writeToFileAtomically($(argv[1]), true);
    return "tiff";
  }
  return "none";
}"#;
        let out = Command::new("osascript")
            .args(["-l", "JavaScript", "-e", JXA_PASTEBOARD_IMAGE])
            .arg(&dst_png)
            .arg(&raw_tiff)
            .output()
            .map_err(|e| anyhow::anyhow!("读取 macOS 剪贴板图片失败: {e}"))?;
        if !out.status.success() {
            let _ = fs::remove_file(&dst_png);
            let _ = fs::remove_file(&raw_tiff);
            return Ok(None);
        }
        let kind = String::from_utf8_lossy(&out.stdout).trim().to_string();
        match kind.as_str() {
            "png" if dst_png.is_file() => Ok(Some(dst_png)),
            "tiff" if raw_tiff.is_file() => {
                if let Ok(sips_out) = Command::new("/usr/bin/sips")
                    .args(["-s", "format", "png"])
                    .arg(&raw_tiff)
                    .arg("--out")
                    .arg(&dst_png)
                    .output()
                    && sips_out.status.success()
                    && dst_png.is_file()
                {
                    let _ = fs::remove_file(&raw_tiff);
                    return Ok(Some(dst_png));
                }
                Ok(Some(raw_tiff))
            }
            _ => {
                let _ = fs::remove_file(&dst_png);
                let _ = fs::remove_file(&raw_tiff);
                Ok(None)
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn try_extract_macos_pasteboard_image(
        &mut self,
        _is_discovery: bool,
    ) -> anyhow::Result<Option<PathBuf>> {
        Ok(None)
    }

    pub fn insert_brief_markdown_refs(
        &mut self,
        is_discovery: bool,
        items: &[(PathBuf, bool)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() {
            return;
        }
        let snippets: Vec<String> = items
            .iter()
            .map(|(p, is_img)| format_markdown_attachment_ref(p, *is_img))
            .collect();
        let joined = snippets.join("\n");
        let (input, attachments) = if is_discovery {
            (&self.board_discovery_input, &mut self.board_discovery_attachments)
        } else {
            (&self.amend_modal_input, &mut self.amend_modal_attachments)
        };
        input.update(cx, |ed, cx| {
            ed.replace(joined, window, cx);
        });
        for (p, _) in items {
            if !attachments.contains(p) {
                attachments.push(p.clone());
            }
        }
        if is_discovery {
            self.discovery_draft_has_text = !self
                .board_discovery_input
                .read(cx)
                .value()
                .trim()
                .is_empty();
        } else {
            self.amend_draft_has_text = !self
                .amend_modal_input
                .read(cx)
                .value()
                .trim()
                .is_empty();
        }
        cx.notify();
    }

    pub fn record_brief_editor_paste_event(&mut self) {
        self.last_brief_paste_at = Some(std::time::Instant::now());
    }

    pub fn consume_recent_brief_editor_paste_event(&mut self) -> bool {
        self.last_brief_paste_at
            .take()
            .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(80))
    }

    pub fn handle_brief_clipboard_paste(
        &mut self,
        is_discovery: bool,
        item: &ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // 1. ExternalPaths 严格优先于 String，避免 Finder 复制文件附带文件名纯文本被拦截
        let mut ext_paths: Vec<PathBuf> = Vec::new();
        for entry in &item.entries {
            if let ClipboardEntry::ExternalPaths(ext) = entry {
                for p in ext.paths() {
                    if !p.as_os_str().is_empty() {
                        ext_paths.push(p.clone());
                    }
                }
            }
        }
        if !ext_paths.is_empty() {
            let mut added_refs: Vec<(PathBuf, bool)> = Vec::new();
            for p in ext_paths {
                match self.copy_or_link_brief_attachment(is_discovery, &p) {
                    Ok((resolved, _)) => {
                        let is_img = is_image_preview_file(&resolved);
                        added_refs.push((resolved, is_img));
                    }
                    Err(e) => {
                        self.set_notice(true, format!("添加粘贴文件失败: {e}"), cx);
                    }
                }
            }
            if !added_refs.is_empty() {
                self.insert_brief_markdown_refs(is_discovery, &added_refs, window, cx);
                return true;
            }
            return false;
        }

        let mut clipboard_text = String::new();
        for entry in &item.entries {
            if let ClipboardEntry::String(s) = entry {
                clipboard_text.push_str(&s.text);
            }
        }
        if !should_trigger_macos_pasteboard_image_fallback(&clipboard_text) {
            return false;
        }

        // 2. gpui 剪贴板 Image
        let mut image_refs: Vec<(PathBuf, bool)> = Vec::new();
        for entry in &item.entries {
            if let ClipboardEntry::Image(img) = entry
                && !img.bytes.is_empty()
            {
                match self.save_brief_clipboard_image(is_discovery, img) {
                    Ok(saved) => image_refs.push((saved, true)),
                    Err(e) => {
                        self.set_notice(true, format!("保存剪贴板图片失败: {e}"), cx);
                    }
                }
            }
        }
        if !image_refs.is_empty() {
            self.insert_brief_markdown_refs(is_discovery, &image_refs, window, cx);
            return true;
        }

        // 3. macOS NSPasteboard (public.png / public.tiff) 兜底
        match self.try_extract_macos_pasteboard_image(is_discovery) {
            Ok(Some(saved)) => {
                self.insert_brief_markdown_refs(is_discovery, &[(saved, true)], window, cx);
                true
            }
            Ok(None) => false,
            Err(e) => {
                self.set_notice(true, format!("保存剪贴板图片失败: {e}"), cx);
                false
            }
        }
    }

    pub fn clear_discovery_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.board_discovery_input
            .update(cx, |ed, cx| ed.set_value("", window, cx));
        self.discovery_draft_has_text = false;
        self.board_discovery_attachments.clear();
        self.promoting_discovery_id = None;
        self.board_discovery_selected_id = None;
        self.board_discovery_view_mode = DiscoveryEditorViewMode::Edit;
        self.attachment_image_preview = None;
        self.discard_uncommitted_discovery_draft_dir();
        cx.notify();
    }

    pub fn clear_amend_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.amend_modal_input
            .update(cx, |ed, cx| ed.set_value("", window, cx));
        self.amend_draft_has_text = false;
        self.amend_modal_attachments.clear();
        self.amend_modal_view_mode = DiscoveryEditorViewMode::Edit;
        self.attachment_image_preview = None;
        self.discard_uncommitted_amend_draft_dir();
        cx.notify();
    }

    pub fn delete_discovery_record(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        self.ensure_discovery_history_loaded(ws_id);
        let active_draft_dir = self
            .active_discovery_draft_id
            .as_deref()
            .map(|did| Self::discovery_prompts_root(ws_id).join(discovery_dir_name_for_id(did)));
        let mut removed: Option<DiscoveryRecord> = None;
        if let Some(list) = self.board_discovery_history.get_mut(&ws_id)
            && let Some(pos) = list.iter().position(|r| r.id == id)
        {
            removed = Some(list.remove(pos));
            save_discovery_history_disk(ws_id, list, active_draft_dir.as_deref());
        }
        if let Some(rec) = removed {
            remove_discovery_storage(ws_id, &rec);
        }
        if self.board_discovery_selected_id.as_deref() == Some(id) {
            self.board_discovery_selected_id = None;
        }
        if self.promoting_discovery_id.as_deref() == Some(id) {
            self.promoting_discovery_id = None;
        }
        if self.confirming_delete_discovery_id.as_deref() == Some(id) {
            self.confirming_delete_discovery_id = None;
        }
        self.set_notice(false, "已删除孵化历史记录", cx);
    }

    pub fn clear_all_discovery_history(&mut self, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        self.ensure_discovery_history_loaded(ws_id);
        let active_draft_dir = self
            .active_discovery_draft_id
            .as_deref()
            .map(|did| Self::discovery_prompts_root(ws_id).join(discovery_dir_name_for_id(did)));
        let prev = self
            .board_discovery_history
            .get_mut(&ws_id)
            .map(std::mem::take)
            .unwrap_or_default();
        for rec in &prev {
            remove_discovery_storage(ws_id, rec);
        }
        save_discovery_history_disk(ws_id, &[], active_draft_dir.as_deref());
        self.board_discovery_selected_id = None;
        self.promoting_discovery_id = None;
        self.confirming_delete_discovery_id = None;
        self.confirming_clear_discovery_history = false;
        self.set_notice(false, "已清空当前工作区孵化历史", cx);
    }

    /// 打开统一「+ 新建需求」弹窗（支持探索孵化与直接建变更无缝切换且保留草稿与附件）
    pub fn open_new_req_modal(
        &mut self,
        mode: NewRequirementMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_all_modals();
        if let Some(ws_id) = self.active_workspace_id {
            self.ensure_discovery_history_loaded(ws_id);
        }
        self.new_req_mode = mode;
        self.board_discovery_view_mode = DiscoveryEditorViewMode::Edit;
        self.board_discovery_session = BoardSessionChoice::NewSession(None);
        self.confirming_delete_discovery_id = None;
        self.confirming_clear_discovery_history = false;
        self.show_new_req_modal = true;
        if mode == NewRequirementMode::DirectChange
            && self
                .board_quick_slug_input
                .read(cx)
                .value()
                .trim()
                .is_empty()
        {
            let body = self
                .board_discovery_input
                .read(cx)
                .value()
                .trim()
                .to_string();
            if !body.is_empty() {
                let slug = suggest_change_slug(&body);
                self.board_quick_slug_input
                    .update(cx, |i, cx| i.set_value(&slug, window, cx));
            }
        }
        self.board_discovery_input
            .update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    /// 切换「+ 新建需求」弹窗模式（保留用户输入草稿与附件）
    pub fn set_new_req_mode(
        &mut self,
        mode: NewRequirementMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_req_mode = mode;
        if mode == NewRequirementMode::DirectChange
            && self
                .board_quick_slug_input
                .read(cx)
                .value()
                .trim()
                .is_empty()
        {
            let body = self
                .board_discovery_input
                .read(cx)
                .value()
                .trim()
                .to_string();
            if !body.is_empty() {
                let slug = suggest_change_slug(&body);
                self.board_quick_slug_input
                    .update(cx, |i, cx| i.set_value(&slug, window, cx));
            }
        }
        cx.notify();
    }

    pub fn load_discovery_record(
        &mut self,
        record_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        self.ensure_discovery_history_loaded(ws_id);
        let Some(rec) = self
            .board_discovery_history
            .get(&ws_id)
            .and_then(|list| list.iter().find(|r| r.id == record_id))
            .cloned()
        else {
            return;
        };
        self.discard_uncommitted_discovery_draft_dir();
        self.board_discovery_input
            .update(cx, |i, cx| i.set_value(&rec.body, window, cx));
        self.discovery_draft_has_text = !rec.body.trim().is_empty();
        self.board_discovery_attachments = rec.attachments;
        self.board_discovery_selected_id = Some(rec.id);
        self.board_discovery_view_mode = DiscoveryEditorViewMode::Edit;
        cx.notify();
    }

    pub fn remove_modal_attachment(
        &mut self,
        is_discovery: bool,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let removed_opt = if is_discovery {
            (idx < self.board_discovery_attachments.len())
                .then(|| self.board_discovery_attachments.remove(idx))
        } else {
            (idx < self.amend_modal_attachments.len())
                .then(|| self.amend_modal_attachments.remove(idx))
        };
        if let Some(removed) = removed_opt {
            if self.attachment_image_preview.as_ref() == Some(&removed) {
                self.attachment_image_preview = None;
            }
            let input = if is_discovery {
                &self.board_discovery_input
            } else {
                &self.amend_modal_input
            };
            let cur_body = input.read(cx).value().to_string();
            let updated_body = remove_attachment_markdown_refs(&cur_body, &[removed]);
            if updated_body != cur_body {
                input.update(cx, |ed, cx| ed.set_value(&updated_body, window, cx));
                if is_discovery {
                    self.discovery_draft_has_text = !updated_body.trim().is_empty();
                } else {
                    self.amend_draft_has_text = !updated_body.trim().is_empty();
                }
            }
            cx.notify();
        }
    }

    pub fn clear_modal_attachments(
        &mut self,
        is_discovery: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let removed_all = if is_discovery {
            std::mem::take(&mut self.board_discovery_attachments)
        } else {
            std::mem::take(&mut self.amend_modal_attachments)
        };
        if let Some(preview_p) = &self.attachment_image_preview
            && removed_all.contains(preview_p)
        {
            self.attachment_image_preview = None;
        }
        if !removed_all.is_empty() {
            let input = if is_discovery {
                &self.board_discovery_input
            } else {
                &self.amend_modal_input
            };
            let cur_body = input.read(cx).value().to_string();
            let updated_body = remove_attachment_markdown_refs(&cur_body, &removed_all);
            if updated_body != cur_body {
                input.update(cx, |ed, cx| ed.set_value(&updated_body, window, cx));
                if is_discovery {
                    self.discovery_draft_has_text = !updated_body.trim().is_empty();
                } else {
                    self.amend_draft_has_text = !updated_body.trim().is_empty();
                }
            }
        }
        cx.notify();
    }

    pub fn quick_promote_discovery_now(
        &mut self,
        discovery_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        self.ensure_discovery_history_loaded(ws_id);
        let Some(rec) = self
            .board_discovery_history
            .get(&ws_id)
            .and_then(|list| list.iter().find(|r| r.id == discovery_id))
            .cloned()
        else {
            self.set_notice(true, "未找到对应的需求孵化记录", cx);
            return;
        };

        if let Some(existing_chg) = rec
            .promoted_change
            .clone()
            .filter(|s| !s.trim().is_empty())
        {
            self.show_new_req_modal = false;
            let mut cfg = self.hub.workspace_flow_config(ws_id);
            cfg.active_change = Some(existing_chg.clone());
            if cfg.mode == FlowMode::Scratch {
                cfg.mode = FlowMode::SpecDriven;
            }
            self.hub.set_workspace_flow_config(ws_id, cfg);
            self.openspec_selected_change = Some(existing_chg);
            self.board_sub_view = BoardSubView::Requirement;
            self.switch_main_tab(MainTab::Board, false, cx);
            cx.notify();
            return;
        }

        let slug = rec
            .suggested_slug
            .as_deref()
            .map(suggest_change_slug)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                rec.final_title
                    .as_deref()
                    .map(suggest_change_slug)
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                (!rec.body.trim().is_empty())
                    .then(|| suggest_change_slug(&rec.body))
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| suggest_change_slug(&rec.title));

        if slug.trim().is_empty() {
            self.promote_discovery_to_change(discovery_id, window, cx);
            return;
        }

        self.discard_uncommitted_discovery_draft_dir();
        let chosen_root = self.resolve_selected_new_req_spec_root();
        let Some((target_ws_id, root, created_hub_branch)) =
            self.resolve_or_create_root_for_new_change(ws_id, &slug, chosen_root, true, cx)
        else {
            self.promote_discovery_to_change(discovery_id, window, cx);
            return;
        };

        let created = match create_openspec_change_ex(&root, &slug, false) {
            Ok(c) => c,
            Err(e) => {
                self.set_notice(true, format!("一键转正创建变更失败: {e:#}"), cx);
                return;
            }
        };

        let mut cfg = self.hub.workspace_flow_config(target_ws_id);
        cfg.mode = FlowMode::SpecDriven;
        cfg.spec_root = Some(root.clone());
        cfg.active_change = Some(created.clone());
        self.hub.set_workspace_flow_config(target_ws_id, cfg);

        let result_body = rec
            .result_file
            .as_ref()
            .and_then(|p| fs::read_to_string(p).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let summary_text = rec
            .final_summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let full_brief = compose_brief_with_attachments(&rec.body, &rec.attachments);
        let prop_path = root
            .join("openspec")
            .join("changes")
            .join(&created)
            .join("proposal.md");
        let zh_title = rec
            .final_title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| extract_chinese_proposal_title(&rec.title, &created));
        let raw_md = if let Some(rb) = result_body {
            if rb.trim_start().starts_with("# ") {
                rb
            } else {
                format!("# {zh_title}\n\n{rb}\n")
            }
        } else if let Some(sum) = summary_text {
            format!(
                "# {zh_title}\n\n## Why\n\n{sum}\n\n## Background\n\n{full_brief}\n\n## What Changes\n\n- 基于只读孵化结果立项\n"
            )
        } else {
            format!(
                "# {zh_title}\n\n## Why\n\n{full_brief}\n\n## What Changes\n\n- 待补充或由规划终端细化\n"
            )
        };
        let clean_md = if prop_path.is_file() {
            raw_md
        } else {
            let md = raw_md.trim_start_matches(['\r', '\n']).to_string();
            if let Some(parent) = prop_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(&prop_path, &md);
            md
        };
        let baseline = ProposalBaseline {
            content_sha256: compute_sha256_hex(&clean_md),
            version: 1,
            git_commit: read_git_head_short(&root),
            recorded_at: now_unix_i64(),
            snapshot_rel_path: String::new(),
        };
        let _ = self
            .hub
            .flow_set_proposal_baseline(target_ws_id, baseline, &clean_md);

        if let Some(list) = self.board_discovery_history.get_mut(&ws_id)
            && let Some(item) = list.iter_mut().find(|r| r.id == discovery_id)
        {
            item.promoted_change = Some(created.clone());
            item.status = "promoted".to_string();
            item.updated_at = Some(now_unix_i64() as u64);
            save_discovery_history_disk(ws_id, list, None);
        }

        self.openspec_selected_root = Some(root.clone());
        self.openspec_selected_change = Some(created.clone());
        self.board_validate_reports.remove(&target_ws_id);
        self.board_dispatch_state.remove(&target_ws_id);
        self.board_apply_dispatch_state.remove(&target_ws_id);
        self.last_tasks_poll_hash.remove(&target_ws_id);
        self.board_selected_artifact_id = None;
        self.board_selected_artifact_file = None;
        self.show_new_req_modal = false;
        self.promoting_discovery_id = None;
        self.board_discovery_selected_id = None;
        self.refresh_openspec_snapshot(cx);
        self.refresh_rail_spec_overview(cx);
        self.board_sub_view = BoardSubView::Requirement;
        self.switch_main_tab(MainTab::Board, false, cx);

        let branch_tip = created_hub_branch
            .map(|b| format!("（已自动在总仓切出需求分支 `{b}`）"))
            .unwrap_or_default();
        self.set_notice(false, format!("已一键转正为变更 `{created}`{branch_tip}"), cx);
        cx.notify();
    }

    /// 一键将指定孵化记录转正为 OpenSpec 变更草稿，预填描述、附件与建议 slug 并切换到直接建变更模式
    pub fn promote_discovery_to_change(
        &mut self,
        discovery_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        self.ensure_discovery_history_loaded(ws_id);
        let Some(rec) = self
            .board_discovery_history
            .get(&ws_id)
            .and_then(|list| list.iter().find(|r| r.id == discovery_id))
            .cloned()
        else {
            self.set_notice(true, "未找到对应的需求孵化记录", cx);
            return;
        };
        self.discard_uncommitted_discovery_draft_dir();
        let slug = if !rec.body.trim().is_empty() {
            suggest_change_slug(&rec.body)
        } else if let Some(first_name) = rec
            .attachments
            .first()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
        {
            suggest_change_slug(first_name)
        } else {
            suggest_change_slug(&rec.title)
        };
        self.board_discovery_input
            .update(cx, |i, cx| i.set_value(&rec.body, window, cx));
        self.discovery_draft_has_text = !rec.body.trim().is_empty();
        self.board_discovery_attachments = rec.attachments;
        self.board_discovery_selected_id = Some(rec.id.clone());
        if !slug.is_empty() {
            self.board_quick_slug_input
                .update(cx, |i, cx| i.set_value(&slug, window, cx));
        }
        self.promoting_discovery_id = Some(rec.id);
        self.new_req_mode = NewRequirementMode::DirectChange;
        self.show_new_req_modal = true;
        self.board_discovery_view_mode = DiscoveryEditorViewMode::Edit;
        cx.notify();
    }

    pub fn board_dispatch_session_for(&self, ws_id: WorkspaceId) -> BoardSessionChoice {
        match self.board_dispatch_session.get(&ws_id).cloned() {
            Some(BoardSessionChoice::FollowRole) | None => BoardSessionChoice::NewSession(None),
            Some(choice) => choice,
        }
    }

    pub fn set_board_dispatch_session(
        &mut self,
        ws_id: WorkspaceId,
        choice: BoardSessionChoice,
        cx: &mut Context<Self>,
    ) {
        self.board_dispatch_session.insert(ws_id, choice);
        cx.notify();
    }

    pub fn amend_explore_session_choice_for(&self, ws_id: WorkspaceId) -> BoardSessionChoice {
        if let Some(choice) = &self.amend_explore_session_choice {
            match choice {
                BoardSessionChoice::FollowRole => return BoardSessionChoice::NewSession(None),
                BoardSessionChoice::Existing(agent) => {
                    let alive = self.hub.workspace_terminals(ws_id).into_iter().any(|t| {
                        t.is_alive() && t.provider_id != "shell" && t.agent_name == *agent
                    });
                    if alive {
                        return choice.clone();
                    }
                }
                BoardSessionChoice::NewSession(_) => return choice.clone(),
            }
        }
        self.board_dispatch_session_for(ws_id)
    }

    pub fn set_amend_explore_session_choice(
        &mut self,
        choice: BoardSessionChoice,
        cx: &mut Context<Self>,
    ) {
        self.amend_explore_session_choice = Some(choice);
        cx.notify();
    }

    /// 按目标角色与会话策略解析已有存活终端；仅当确认业务校验与 Prompt 准备均成功后再调用本方法
    pub fn resolve_board_dispatch_terminal(
        &mut self,
        ws_id: WorkspaceId,
        role: BoardDispatchRole,
        choice: &BoardSessionChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(String, bool)> {
        let alive_terms: HashSet<String> = self
            .hub
            .workspace_terminals(ws_id)
            .into_iter()
            .filter(|t| t.is_alive() && t.provider_id != "shell")
            .map(|t| t.agent_name.clone())
            .collect();

        let provider_opt = match choice {
            BoardSessionChoice::Existing(agent_name) => {
                if alive_terms.contains(agent_name) {
                    return Some((agent_name.clone(), false));
                }
                self.set_notice(
                    true,
                    "指定会话已退出，请改选已有在线会话或新建会话",
                    cx,
                );
                return None;
            }
            BoardSessionChoice::FollowRole | BoardSessionChoice::NewSession(None) => None,
            BoardSessionChoice::NewSession(Some(pid)) => Some(pid.as_str()),
        };

        let ai_providers: Vec<_> = self
            .plugin_host
            .available_providers()
            .into_iter()
            .filter(|p| p.id != "shell")
            .collect();
        let Some(provider) = provider_opt
            .and_then(|pid| ai_providers.iter().find(|p| p.id == pid))
            .or_else(|| ai_providers.iter().find(|p| p.id == self.selected_provider_id))
            .or_else(|| ai_providers.first())
            .cloned()
        else {
            self.open_cli_settings(window, cx);
            self.set_notice(true, "本机暂无可用 AI CLI，请先安装或启用后再试", cx);
            return None;
        };

        if self.active_workspace_id != Some(ws_id)
            && let Some(proj_id) = self
                .store
                .lock()
                .ok()
                .and_then(|s| s.get_workspace(ws_id).map(|w| w.project_id))
        {
            self.select_workspace(proj_id, ws_id, cx);
        }

        let before_alive: HashSet<String> = self
            .hub
            .workspace_terminals(ws_id)
            .into_iter()
            .filter(|t| t.is_alive())
            .map(|t| t.agent_name.clone())
            .collect();

        let sys_role = match role {
            BoardDispatchRole::Planner => "lead",
            BoardDispatchRole::Reviewer => "reviewer",
            BoardDispatchRole::Implementer => "coder",
        };
        let prev_pid = self.selected_provider_id.clone();
        self.spawn_terminal_with_role(Some(provider.id.clone()), sys_role, None, window, cx);
        self.selected_provider_id = prev_pid;

        let after_terms = self.hub.workspace_terminals(ws_id);
        let new_agent = self
            .active_terminal
            .as_ref()
            .filter(|name| {
                !before_alive.contains(*name)
                    && after_terms
                        .iter()
                        .any(|t| t.agent_name == **name && t.is_alive())
            })
            .cloned()
            .or_else(|| {
                after_terms
                    .iter()
                    .rev()
                    .find(|t| t.is_alive() && !before_alive.contains(&t.agent_name))
                    .map(|t| t.agent_name.clone())
            });

        new_agent.map(|agent| (agent, true))
    }

    pub fn board_start_discovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let idea = self
            .board_discovery_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if idea.is_empty() && self.board_discovery_attachments.is_empty() {
            self.set_notice(true, "请先输入需求描述或添加参考附件", cx);
            return;
        }
        let Some(draft_dir) = self.ensure_active_discovery_draft_dir(ws_id) else {
            self.set_notice(true, "创建需求孵化目录失败", cx);
            return;
        };
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let draft_id = self
            .active_discovery_draft_id
            .clone()
            .unwrap_or_else(|| format!("disc-{ts}"));
        let attachments = self.board_discovery_attachments.clone();
        let full_brief = compose_brief_with_attachments(&idea, &attachments);
        let prompt_file = draft_dir.join("discovery.md");
        let result_file = draft_dir.join("result.md");
        let md_doc = format!(
            "# 只读需求孵化 (Discovery)\n\n- workspace_id: `{ws_id}`\n- discovery_id: `{draft_id}`\n- result_file: `{}`\n\n## 用户输入与参考资料\n\n{full_brief}\n\n## 执行要求\n\n请先保持**只读**（禁止修改任何业务代码），结合当前代码库调用链与既有 `openspec/specs/` 规范，输出结构化需求扩展简报：\n1. **业务场景拆解**：正常主流程 + 异常/并发/幂等/存量兼容等边界场景；\n2. **代码影响面雷达**：明确可能涉及的子仓清单、核心模块/接口及上下游依赖；\n3. **非目标范围 (Non-Goals)**：明确本次不做的事项；\n4. **待拍板选择题**：列出 3~5 个需人工确认的歧义问题。\n\n## 与看板历史双向联动协议（重要）\n\n- 当与用户讨论定型后，请将最终精炼提案写入 `{}`，并执行：\n  `arbiter-ctl discovery sync --workspace-id {ws_id} --id {draft_id} --status ready --title \"<最终中文标题>\" --slug \"<suggested-slug>\" --result-file \"{}\" --summary \"<精炼摘要>\"`\n- 如用户直接要求「转正/立项」，可直接执行：\n  `arbiter-ctl spec promote --workspace-id {ws_id} --discovery-id {draft_id} --slug \"<suggested-slug>\" --title \"<最终中文标题>\" --summary \"<精炼摘要>\"`\n",
            result_file.display(),
            result_file.display(),
            result_file.display()
        );
        let summary_line = idea
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("请查阅附件与完整需求说明");
        let summary_preview: String = summary_line.chars().take(80).collect();

        if let Err(e) = fs::create_dir_all(&draft_dir).and_then(|_| fs::write(&prompt_file, &md_doc)) {
            self.set_notice(true, format!("写入需求孵化上下文失败: {e}"), cx);
            return;
        }

        let choice = self.board_discovery_session.clone();
        let Some((agent, newly_spawned)) = self.resolve_board_dispatch_terminal(
            ws_id,
            BoardDispatchRole::Planner,
            &choice,
            window,
            cx,
        ) else {
            return;
        };

        self.ensure_discovery_history_loaded(ws_id);
        let rec = DiscoveryRecord {
            id: draft_id.clone(),
            created_at: (ts / 1000) as u64,
            title: summary_preview.clone(),
            body: idea.clone(),
            attachments: attachments.clone(),
            agent_name: agent.clone(),
            prompt_file: Some(prompt_file.clone()),
            dir_path: Some(draft_dir),
            promoted_change: None,
            status: "incubating".to_string(),
            final_title: None,
            final_summary: None,
            suggested_slug: None,
            result_file: Some(result_file.clone()),
            updated_at: Some((ts / 1000) as u64),
        };
        let list = self.board_discovery_history.entry(ws_id).or_default();
        list.insert(0, rec);
        if list.len() > 30 {
            for evicted in list.drain(30..) {
                remove_discovery_storage(ws_id, &evicted);
            }
        }
        save_discovery_history_disk(ws_id, list, None);
        self.active_discovery_draft_id = None;

        let msg = format!(
            "[只读需求孵化 (Discovery)] 请先读取完整上下文 `{}`，保持只读分析代码与规范并输出需求扩展简报。讨论定型后请把最终摘要写入 `{}` 并执行 `arbiter-ctl discovery sync --workspace-id {ws_id} --id {draft_id} --status ready ...` 同步到孵化历史（如用户要求直接转正可运行 `arbiter-ctl spec promote`）。",
            prompt_file.display(),
            result_file.display()
        );

        match self.hub.dispatch_human_message(ws_id, &agent, msg) {
            Ok(()) => {
                let disc_title = if !idea.trim().is_empty() {
                    extract_chinese_proposal_title(&idea, "需求孵化")
                } else {
                    summary_preview.clone()
                };
                self.maybe_set_auto_chinese_session_title(
                    ws_id,
                    &agent,
                    format!("需求孵化 · {disc_title}"),
                );
                self.show_new_req_modal = false;
                self.board_discovery_view_mode = DiscoveryEditorViewMode::Edit;
                self.board_discovery_selected_id = None;
                self.board_discovery_attachments.clear();
                self.board_discovery_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                self.discovery_draft_has_text = false;
                self.active_tab = MainTab::Swarm;
                self.activate_workspace_terminal(ws_id, Some(agent.clone()));
                let fh = self.ensure_terminal_focus_handle(ws_id, &agent, cx);
                fh.focus(window, cx);
                if newly_spawned {
                    self.set_notice(
                        false,
                        format!("已自动启动 @{agent} 并排队派发只读需求孵化任务（CLI 就绪后自动开始）"),
                        cx,
                    );
                } else {
                    self.set_notice(false, format!("已派发只读需求孵化任务给 @{agent}"), cx);
                }
            }
            Err(e) => self.set_notice(true, format!("派发失败: {e:#}"), cx),
        }
        cx.notify();
    }

    pub fn board_dispatch_design_critic(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let cfg = self.hub.workspace_flow_config(ws_id);
        if cfg.mode == FlowMode::Scratch {
            self.set_notice(true, "仅 OpenSpec 变更支持方案挑刺，请先创建或选择变更", cx);
            return;
        }
        let (Some(root), Some(change)) = (cfg.spec_root.clone(), cfg.active_change.clone()) else {
            self.set_notice(true, "当前工作区尚未绑定 OpenSpec 变更，无法发起方案挑刺", cx);
            return;
        };
        let change_dir = root.join("openspec").join("changes").join(&change);
        let mut candidate_dirs = vec![change_dir.clone()];
        let chg_id = self.active_workspace().and_then(|w| {
            w.worktree_spec()
                .and_then(|s| s.change_id.clone())
                .or_else(|| cfg.change_id.clone())
        });
        if let Some(ws) = self.active_workspace()
            && let Some(spec) = ws.worktree_spec()
        {
            for r in spec.business_repos() {
                if let Some(sub) = find_subrepo_change_dir(
                    &r.worktree_path,
                    &change,
                    chg_id.as_deref(),
                ) {
                    candidate_dirs.push(sub);
                }
            }
        }
        if !candidate_dirs.iter().any(|d| d.is_dir()) {
            self.set_notice(true, format!("未找到 OpenSpec 变更目录: {change}"), cx);
            return;
        }
        let has_plan_doc = candidate_dirs.iter().any(|d| {
            d.join("proposal.md").is_file()
                || d.join("design.md").is_file()
                || d.join("overall-design.md").is_file()
        });
        if !has_plan_doc {
            self.set_notice(
                true,
                "请先生成 proposal.md / design.md 方案文档再发起挑刺",
                cx,
            );
            return;
        }

        let choice = self.board_dispatch_session_for(ws_id);
        let Some((target_agent, newly_spawned)) = self.resolve_board_dispatch_terminal(
            ws_id,
            BoardDispatchRole::Reviewer,
            &choice,
            window,
            cx,
        ) else {
            return;
        };
        match self
            .hub
            .flow_dispatch_design_critic(ws_id, "user", Some(&target_agent))
        {
            Ok(critic) => {
                self.board_dispatch_state.insert(
                    ws_id,
                    OpenSpecDispatchState {
                        active_phase: Some("critic".to_string()),
                        target_agent: Some(critic.clone()),
                        dispatched_at: now_unix_i64(),
                        ..Default::default()
                    },
                );
                let zh_title = self.resolve_change_display_title(Some(&root), &change);
                self.maybe_set_auto_chinese_session_title(
                    ws_id,
                    &critic,
                    format!("方案挑刺 · {zh_title}"),
                );
                if newly_spawned {
                    self.active_tab = MainTab::Swarm;
                    self.activate_workspace_terminal(ws_id, Some(critic.clone()));
                    let fh = self.ensure_terminal_focus_handle(ws_id, &critic, cx);
                    fh.focus(window, cx);
                    self.set_notice(
                        false,
                        format!("已自动启动 @{critic} 并排队派发方案挑刺（CLI 就绪后自动开始）"),
                        cx,
                    );
                } else {
                    self.set_notice(false, format!("已派发方案挑刺给 @{critic}"), cx);
                }
            }
            Err(e) => self.set_notice(true, format!("派发方案挑刺失败: {e:#}"), cx),
        }
        cx.notify();
    }

    pub fn board_hot_swap_task(
        &mut self,
        key: String,
        target_agent: String,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        match self
            .hub
            .flow_hot_swap_task(ws_id, &key, &target_agent, "user", None)
        {
            Ok(_) => self.set_notice(
                false,
                format!("已将任务 #{key} 热转接给 @{target_agent}"),
                cx,
            ),
            Err(e) => self.set_notice(true, format!("热接力失败: {e:#}"), cx),
        }
        cx.notify();
    }

    pub fn board_resolve_escalation(&mut self, key: String, approve: bool, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        match self.hub.flow_resolve_escalation(ws_id, &key, approve) {
            Ok(_) => {
                self.refresh_openspec_snapshot(cx);
                self.refresh_rail_spec_overview(cx);
                self.set_notice(
                    false,
                    if approve {
                        format!("已人工裁决通过任务 #{key}")
                    } else {
                        format!("已清空升级标记，任务 #{key} 可继续返工")
                    },
                    cx,
                );
            }
            Err(e) => self.set_notice(true, format!("裁决失败: {e:#}"), cx),
        }
        cx.notify();
    }

    pub fn board_add_check_from_ui(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        let name = self.check_new_name_input.read(cx).value().trim().to_string();
        let cmd = self.check_new_cmd_input.read(cx).value().trim().to_string();
        let kind = self.check_new_kind;
        let repo = self.check_new_repo.clone();
        match self
            .hub
            .flow_add_check(ws_id, name, kind, repo, cmd, true)
        {
            Ok(item) => {
                self.check_new_name_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                self.check_new_cmd_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                self.set_notice(false, format!("已添加验证项 [{}] {}", item.id, item.name), cx);
            }
            Err(e) => self.set_notice(true, format!("添加验证项失败: {e:#}"), cx),
        }
        cx.notify();
    }

    pub fn board_remove_check(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        self.hub.flow_remove_check(ws_id, &id);
        cx.notify();
    }

    pub fn board_toggle_manual_check(&mut self, id: String, passed: bool, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        let st = if passed {
            FlowCheckStatus::Passed
        } else {
            FlowCheckStatus::Failed
        };
        if let Err(e) = self.hub.flow_set_check_result(
            ws_id,
            &id,
            st,
            Some(if passed { 0 } else { 1 }),
            String::new(),
        ) {
            self.set_notice(true, format!("更新验证状态失败: {e:#}"), cx);
        }
        cx.notify();
    }

    pub fn board_run_command_check(&mut self, check: FlowCheckItem, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        if self.running_check_ids.contains(&check.id) {
            return;
        }
        let Some(ws) = self.active_workspace() else {
            return;
        };
        let Some(proj) = self.active_project() else {
            return;
        };
        let work_dir = check
            .repo_name
            .as_deref()
            .and_then(|rn| {
                ws.worktree_spec()
                    .and_then(|s| s.mounted_repos.iter().find(|r| r.repo_name == rn))
                    .map(|r| r.worktree_path.clone())
                    .or_else(|| proj.find_repo(rn).map(|r| r.abs_path.clone()))
            })
            .unwrap_or_else(|| ws.effective_dir(&proj).to_path_buf());

        let cid = check.id.clone();
        let cmd_str = check.command.clone();
        self.running_check_ids.insert(cid.clone());
        let _ = self.hub.flow_set_check_result(
            ws_id,
            &cid,
            FlowCheckStatus::Running,
            None,
            "正在执行...".to_string(),
        );
        cx.notify();

        let hub = self.hub.clone();
        cx.spawn(async move |this, cx| {
            let (status, exit_code, output_tail) = cx
                .background_executor()
                .spawn(async move {
                    let mut cmd = Command::new("sh");
                    cmd.arg("-lc").arg(&cmd_str).current_dir(&work_dir);
                    if let Ok(joined) = std::env::join_paths(collect_search_paths()) {
                        cmd.env("PATH", joined);
                    }
                    match cmd.output() {
                        Ok(out) => {
                            let code = out.status.code().unwrap_or(if out.status.success() { 0 } else { 1 });
                            let combined = format!(
                                "{}{}",
                                String::from_utf8_lossy(&out.stdout),
                                String::from_utf8_lossy(&out.stderr)
                            );
                            let lines: Vec<&str> = combined.lines().collect();
                            let start = lines.len().saturating_sub(60);
                            let tail = lines[start..].join("\n");
                            let st = if out.status.success() {
                                FlowCheckStatus::Passed
                            } else {
                                FlowCheckStatus::Failed
                            };
                            (st, Some(code), tail)
                        }
                        Err(e) => (FlowCheckStatus::Failed, None, format!("执行失败: {e}")),
                    }
                })
                .await;
            let _ = hub.flow_set_check_result(ws_id, &cid, status, exit_code, output_tail);
            let _ = this.update(cx, |app, cx| {
                app.running_check_ids.remove(&cid);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn board_dispatch_check_fix(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let Some(item) = self.hub.flow_checks(ws_id).into_iter().find(|c| c.id == id) else {
            self.set_notice(true, format!("未找到验证项: {id}"), cx);
            return;
        };
        if item.status != FlowCheckStatus::Failed {
            self.set_notice(true, format!("验证项「{}」当前并非失败状态，无需派修", item.name), cx);
            return;
        }
        let repo_hint = item
            .repo_name
            .as_deref()
            .map(|r| format!("\n目标仓库: `{r}`"))
            .unwrap_or_default();
        let msg = format!(
            "[验证检查失败修复 · {}]{repo_hint}\n执行命令: `{}`\n退出码: {}\n输出日志摘要:\n```\n{}\n```\n请定位修复后通知验证重跑。",
            item.name,
            item.command,
            item.exit_code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "-".to_string()),
            item.output_tail
        );
        let choice = self.board_dispatch_session_for(ws_id);
        let Some((agent, newly_spawned)) = self.resolve_board_dispatch_terminal(
            ws_id,
            BoardDispatchRole::Implementer,
            &choice,
            window,
            cx,
        ) else {
            return;
        };
        if newly_spawned {
            self.active_tab = MainTab::Swarm;
            self.activate_workspace_terminal(ws_id, Some(agent.clone()));
            let fh = self.ensure_terminal_focus_handle(ws_id, &agent, cx);
            fh.focus(window, cx);
        }
        match self.hub.dispatch_human_message(ws_id, &agent, msg) {
            Ok(()) => self.set_notice(false, format!("已派发失败日志给 @{agent} 修复"), cx),
            Err(e) => self.set_notice(true, format!("派修失败: {e:#}"), cx),
        }
        cx.notify();
    }

    /// 统计当前工作区未提交或待推送的仓库数（用于顶栏「交付 (N)」角标）
    pub fn deliver_pending_repo_count(&self) -> usize {
        self.collect_deliver_repo_summaries(DeliverScope::All)
            .into_iter()
            .filter(|r| r.dirty_cnt > 0 || r.ahead > 0)
            .count()
    }

    /// 收集当前工作区全部仓库变动摘要，并按 `DeliverScope` 计算推荐预选标记
    pub fn collect_deliver_repo_summaries(&self, scope: DeliverScope) -> Vec<DeliverRepoSummary> {
        let Some(ws) = self.active_workspace() else {
            return Vec::new();
        };
        let cfg = self.hub.workspace_flow_config(ws.id);
        let has_active_change = cfg.mode != FlowMode::Scratch && cfg.active_change.is_some();
        let slug = if has_active_change {
            cfg.active_change
                .clone()
                .or_else(|| ws.worktree_spec().and_then(|s| s.change_slug.clone()))
        } else {
            None
        };
        let change_id = ws
            .worktree_spec()
            .and_then(|s| s.change_id.clone())
            .or(cfg.change_id);

        let resolve_repo_change_dir = |repo_path: &PathBuf| -> Option<String> {
            slug.as_deref().and_then(|s| {
                if dir_has_openspec(repo_path) {
                    find_subrepo_change_dir(repo_path, s, change_id.as_deref())
                        .and_then(|d| d.file_name().and_then(|n| n.to_str()).map(str::to_string))
                } else {
                    None
                }
            })
        };

        let mut rows: Vec<DeliverRepoSummary> = Vec::new();
        if let Some(spec) = ws.worktree_spec() {
            for r in &spec.mounted_repos {
                let st = self
                    .repo_git_statuses
                    .iter()
                    .find(|s| s.repo_name == r.repo_name);
                let dg = self
                    .diff_groups
                    .iter()
                    .find(|g| g.repo_name == r.repo_name);
                let dirty_files: Vec<String> = dg
                    .map(|g| g.files.iter().map(|f| f.rel_path.clone()).collect())
                    .or_else(|| st.map(|s| s.files.iter().map(|f| f.rel_path.clone()).collect()))
                    .unwrap_or_default();
                let dirty_cnt = dirty_files.len();
                let ahead = st.map(|x| x.ahead).unwrap_or(0);
                let behind = st.map(|x| x.behind).unwrap_or(0);
                let mut changed_files = dirty_files;
                if changed_files.is_empty()
                    && ahead > 0
                    && let Some(s) = st
                {
                    changed_files = s
                        .unpushed_files
                        .iter()
                        .map(|f| f.rel_path.clone())
                        .collect();
                }
                rows.push(DeliverRepoSummary {
                    repo_name: r.repo_name.clone(),
                    repo_path: r.worktree_path.clone(),
                    branch: r.branch.clone(),
                    is_spec_hub: r.is_spec_hub,
                    dirty_cnt,
                    ahead,
                    behind,
                    changed_files,
                    spec_change_dir_name: resolve_repo_change_dir(&r.worktree_path),
                    recommended_for_scope: false,
                });
            }
            rows.sort_by_key(|r| r.is_spec_hub);
        } else {
            for st in &self.repo_git_statuses {
                let dg = self
                    .diff_groups
                    .iter()
                    .find(|g| g.repo_name == st.repo_name);
                let dirty_files: Vec<String> = dg
                    .map(|g| g.files.iter().map(|f| f.rel_path.clone()).collect())
                    .unwrap_or_else(|| st.files.iter().map(|f| f.rel_path.clone()).collect());
                let dirty_cnt = dirty_files.len();
                let mut changed_files = dirty_files;
                if changed_files.is_empty() && st.ahead > 0 {
                    changed_files = st
                        .unpushed_files
                        .iter()
                        .map(|f| f.rel_path.clone())
                        .collect();
                }
                rows.push(DeliverRepoSummary {
                    repo_name: st.repo_name.clone(),
                    repo_path: st.repo_path.clone(),
                    branch: st.branch.clone(),
                    is_spec_hub: false,
                    dirty_cnt,
                    ahead: st.ahead,
                    behind: st.behind,
                    changed_files,
                    spec_change_dir_name: resolve_repo_change_dir(&st.repo_path),
                    recommended_for_scope: false,
                });
            }
            for g in &self.diff_groups {
                if rows.iter().any(|r| r.repo_name == g.repo_name) {
                    continue;
                }
                let changed_files: Vec<String> =
                    g.files.iter().map(|f| f.rel_path.clone()).collect();
                let dirty_cnt = changed_files.len();
                rows.push(DeliverRepoSummary {
                    repo_name: g.repo_name.clone(),
                    repo_path: g.repo_path.clone(),
                    branch: g.branch.clone(),
                    is_spec_hub: false,
                    dirty_cnt,
                    ahead: 0,
                    behind: 0,
                    changed_files,
                    spec_change_dir_name: resolve_repo_change_dir(&g.repo_path),
                    recommended_for_scope: false,
                });
            }
        }

        let total_repos = rows.len();
        let is_design_doc = |p: &str| -> bool {
            p.ends_with("design.md")
                || p.ends_with("overall-design.md")
                || p.ends_with("tasks.md")
                || p.ends_with("test-plan.md")
                || p.contains("/specs/")
                || p.starts_with("specs/")
        };
        for r in &mut rows {
            r.recommended_for_scope = match scope {
                DeliverScope::Requirement => {
                    r.is_spec_hub
                        || r.changed_files.iter().any(|p| p.ends_with("proposal.md"))
                        || (total_repos == 1 && r.spec_change_dir_name.is_some())
                }
                DeliverScope::Design => {
                    (!r.is_spec_hub
                        && (r.spec_change_dir_name.is_some()
                            || r.changed_files.iter().any(|p| is_design_doc(p))))
                        || (r.is_spec_hub && r.changed_files.iter().any(|p| is_design_doc(p)))
                }
                DeliverScope::Tasks => {
                    (total_repos == 1 || !r.is_spec_hub) && (r.dirty_cnt > 0 || r.ahead > 0)
                }
                DeliverScope::All => r.dirty_cnt > 0 || r.ahead > 0,
            };
        }
        rows
    }

    /// 生成指定作用域与仓库的默认提交说明模板
    pub fn default_deliver_commit_msg(&self, scope: DeliverScope, repo_name: &str) -> String {
        let Some(ws_id) = self.active_workspace_id else {
            return format!("feat({repo_name}): 阶段交付");
        };
        let cfg = self.hub.workspace_flow_config(ws_id);
        let slug = cfg.active_change.as_deref().unwrap_or("").trim().to_string();
        let spec_root = cfg.spec_root.clone().or_else(|| {
            self.openspec_snapshot
                .as_ref()
                .and_then(|s| s.spec_root.clone())
        });
        let zh_title = if slug.is_empty() {
            String::new()
        } else {
            self.resolve_change_display_title(spec_root.as_deref(), &slug)
        };
        let overlay = self.hub.flow_get_overlay(ws_id);
        let proposal_ver = overlay.proposal_version.max(1);

        match scope {
            DeliverScope::Requirement => {
                if !zh_title.is_empty() && zh_title != slug {
                    format!("docs(openspec): 提案定稿 v{proposal_ver} - {zh_title}")
                } else if !slug.is_empty() {
                    format!("docs(openspec): 提案定稿 v{proposal_ver} ({slug})")
                } else {
                    format!("docs(openspec): 提案定稿 v{proposal_ver}")
                }
            }
            DeliverScope::Design => {
                if !zh_title.is_empty() && zh_title != slug {
                    format!("docs(design): 同步方案与任务 - {zh_title}")
                } else if !slug.is_empty() {
                    format!("docs(design): 同步方案与任务 ({slug})")
                } else {
                    "docs(design): 同步方案与任务".to_string()
                }
            }
            DeliverScope::Tasks | DeliverScope::All => {
                let effective_slug = if slug.is_empty() {
                    "worktree".to_string()
                } else {
                    slug
                };
                let effective_title = if zh_title.is_empty() {
                    effective_slug.clone()
                } else {
                    zh_title
                };
                let change_id = cfg.change_id.clone().unwrap_or_default();
                let done_titles: Vec<String> = self
                    .active_flow_tasks(ws_id)
                    .into_iter()
                    .filter(|t| t.status == SwarmTaskStatus::Done)
                    .take(5)
                    .map(|t| format!("- {}", t.title))
                    .collect();
                let tpl = self
                    .active_project()
                    .and_then(|p| p.commit_template)
                    .filter(|s| !s.trim().is_empty());
                let header = if let Some(t) = tpl {
                    t.replace("{slug}", &effective_slug)
                        .replace("{title}", &effective_title)
                        .replace("{change_id}", &change_id)
                        .replace("{repo}", repo_name)
                } else if change_id.is_empty() {
                    format!("feat({repo_name}): 阶段交付 - {effective_title}")
                } else {
                    format!("feat({repo_name}): #{change_id} 阶段交付 - {effective_title}")
                };
                if done_titles.is_empty() {
                    header
                } else {
                    format!("{header}\n\n{}", done_titles.join("\n"))
                }
            }
        }
    }

    fn apply_deliver_scope_selection(&mut self, scope: DeliverScope) {
        self.deliver_modal_scope = scope;
        let summaries = self.collect_deliver_repo_summaries(scope);
        self.deliver_selected_repos = summaries
            .iter()
            .filter(|r| r.recommended_for_scope && (r.dirty_cnt > 0 || r.ahead > 0))
            .map(|r| r.repo_name.clone())
            .collect();
        self.deliver_pending_commit_prefill.clear();
        for r in &summaries {
            self.deliver_pending_commit_prefill.insert(
                r.repo_name.clone(),
                self.default_deliver_commit_msg(scope, &r.repo_name),
            );
        }
    }

    /// 打开横切「阶段交付弹窗」，按传入作用域预选仓库变动与提交模板
    pub fn open_deliver_modal(&mut self, scope: DeliverScope, cx: &mut Context<Self>) {
        self.close_all_modals();
        self.show_deliver_modal = true;
        self.deliver_modal_checks_expanded = false;
        self.apply_deliver_scope_selection(scope);
        self.refresh_diffs(cx);
        cx.notify();
    }

    /// 关闭横切「阶段交付弹窗」
    pub fn close_deliver_modal(&mut self, cx: &mut Context<Self>) {
        self.show_deliver_modal = false;
        self.deliver_modal_checks_expanded = false;
        cx.notify();
    }

    /// 在阶段交付弹窗内切换作用域并刷新推荐仓库与默认提交模板
    pub fn set_deliver_modal_scope(&mut self, scope: DeliverScope, cx: &mut Context<Self>) {
        self.apply_deliver_scope_selection(scope);
        cx.notify();
    }

    /// 切换阶段交付弹窗内某仓库的选中状态
    pub fn toggle_deliver_repo_selected(&mut self, repo_name: &str, cx: &mut Context<Self>) {
        if !self.deliver_selected_repos.remove(repo_name) {
            self.deliver_selected_repos.insert(repo_name.to_string());
        }
        cx.notify();
    }

    /// 判断当前工作区变更是否已执行不可逆外部归档动作（归档分支/推送/MR）
    pub fn has_executed_irreversible_archive_action(&self) -> bool {
        self.archive_irreversible_executed
            || self.last_archive_report.as_ref().is_some_and(|r| {
                r.all_ok
                    || r.results
                        .iter()
                        .any(|x| x.ok && (x.archive_branch.is_some() || x.mr_url.is_some()))
            })
    }

    /// 打开独立「归档收尾弹窗」
    pub fn open_archive_modal(&mut self, cx: &mut Context<Self>) {
        self.close_all_modals();
        self.archive_modal_confirm_step = if self.has_executed_irreversible_archive_action() {
            ArchiveConfirmStep::ArchivedPushed
        } else {
            ArchiveConfirmStep::Overview
        };
        self.show_archive_modal = true;
        self.refresh_diffs(cx);
        self.refresh_openspec_snapshot(cx);
        cx.notify();
    }

    /// 关闭独立「归档收尾弹窗」
    pub fn close_archive_modal(&mut self, cx: &mut Context<Self>) {
        self.show_archive_modal = false;
        cx.notify();
    }

    /// 获取并按需预填指定仓库的阶段交付提交输入框
    pub fn ensure_deliver_commit_input(
        &mut self,
        repo_name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let ent = self.ensure_ship_commit_input(repo_name, window, cx);
        if let Some(tpl) = self.deliver_pending_commit_prefill.remove(repo_name) {
            let cur = ent.read(cx).value().trim().to_string();
            let matches_last_auto = self
                .deliver_last_auto_commit_msgs
                .get(repo_name)
                .is_some_and(|prev| prev.trim() == cur);
            if cur.is_empty() || matches_last_auto {
                ent.update(cx, |i, cx| i.set_value(&tpl, window, cx));
                self.deliver_last_auto_commit_msgs
                    .insert(repo_name.to_string(), tpl);
            }
        }
        ent
    }

    /// 按指定阶段作用域为仓库填充默认提交说明
    pub fn generate_deliver_commit_msg(
        &mut self,
        repo_name: &str,
        scope: DeliverScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let full = self.default_deliver_commit_msg(scope, repo_name);
        let input = self.ensure_ship_commit_input(repo_name, window, cx);
        input.update(cx, |i, cx| i.set_value(&full, window, cx));
        self.deliver_pending_commit_prefill.remove(repo_name);
        self.deliver_last_auto_commit_msgs
            .insert(repo_name.to_string(), full);
        cx.notify();
    }

    pub fn ensure_ship_commit_input(
        &mut self,
        repo_name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = self.ship_commit_inputs.get(repo_name) {
            return existing.clone();
        }
        let ent = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入提交说明（或点击「自动生成」）...")
        });
        self.ship_commit_inputs.insert(repo_name.to_string(), ent.clone());
        ent
    }

    pub fn generate_ship_commit_msg(
        &mut self,
        repo_name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scope = if self.show_deliver_modal {
            self.deliver_modal_scope
        } else {
            DeliverScope::Tasks
        };
        self.generate_deliver_commit_msg(repo_name, scope, window, cx);
    }

    /// 单仓 OpenSpec 异步归档（自动拉取合并主分支、生成归档分支与知识沉淀、推送并创建 MR）
    pub fn ship_archive_repo_spec(
        &mut self,
        repo_name: String,
        repo_path: PathBuf,
        slug: String,
        cx: &mut Context<Self>,
    ) {
        if self.busy_git_repos.contains(&repo_name) {
            return;
        }
        let repo_name_bg = repo_name.clone();
        self.busy_git_repos.insert(repo_name.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let change_dir = repo_path.join("openspec").join("changes").join(&slug);
                    let has_specs = change_dir.join("specs").is_dir();
                    let input = RepoArchiveBranchInput {
                        repo_name: repo_name_bg,
                        repo_path: repo_path.clone(),
                        change_dir_name: change_dir.is_dir().then_some(slug.clone()),
                        change_slug: slug,
                        hub_proposal_path: None,
                        is_spec_hub: false,
                        skip_specs: !has_specs,
                    };
                    archive_openspec_repo_with_branch_and_mr(&input)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.busy_git_repos.remove(&repo_name);
                match res {
                    Ok(item) => {
                        let summary = item.message.clone();
                        let item_ok = item.ok;
                        app.last_archive_report = Some(WorkspaceArchiveReport {
                            all_ok: item_ok,
                            results: vec![item],
                        });
                        if item_ok {
                            app.archive_irreversible_executed = true;
                            app.archive_modal_confirm_step = ArchiveConfirmStep::ArchivedPushed;
                        }
                        app.refresh_openspec_snapshot(cx);
                        app.refresh_rail_spec_overview(cx);
                        app.refresh_diffs(cx);
                        app.set_notice(false, format!("[{repo_name}] {summary}"), cx);
                    }
                    Err(e) => app.set_notice(true, format!("[{repo_name}] 归档失败: {e:#}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 后台异步提交并可选推送指定仓库改动（带单仓忙态锁防重入）
    pub fn ship_commit_repo(
        &mut self,
        repo_name: String,
        repo_path: PathBuf,
        and_push: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy_git_repos.contains(&repo_name) {
            return;
        }
        let Some(input) = self.ship_commit_inputs.get(&repo_name).cloned() else {
            self.set_notice(true, "请先填写或生成提交说明", cx);
            return;
        };
        let msg = input.read(cx).value().trim().to_string();
        if msg.is_empty() {
            self.set_notice(true, format!("请先填写 {repo_name} 的提交说明"), cx);
            return;
        }
        self.busy_git_repos.insert(repo_name.clone());
        let repo_name_for_err = repo_name.clone();
        let wh = window.window_handle();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let summary = commit_selected_changes(&repo_path, &msg, None)?;
                    let push_res = if and_push {
                        Some(push_repo(&repo_path, &repo_name))
                    } else {
                        None
                    };
                    anyhow::Ok((repo_name, summary, push_res))
                })
                .await;

            let _ = this.update(cx, |app, cx| match outcome {
                Ok((rn, summary, push_opt)) => {
                    app.busy_git_repos.remove(&rn);
                    app.deliver_last_auto_commit_msgs.remove(&rn);
                    let _ = wh.update(cx, |_, window, cx| {
                        input.update(cx, |i, cx| i.set_value("", window, cx));
                    });
                    app.refresh_diffs(cx);
                    let push_ok = push_opt.as_ref().is_some_and(|p| p.success);
                    if app.show_deliver_modal
                        && let Some(ws_id) = app.active_workspace_id
                    {
                        let stage = match app.deliver_modal_scope {
                            DeliverScope::Requirement => "requirement",
                            DeliverScope::Design => "design",
                            DeliverScope::Tasks | DeliverScope::All => "tasks",
                        };
                        let note = if push_ok {
                            format!("[{rn}] 提交并推送阶段交付")
                        } else {
                            format!("[{rn}] 提交阶段交付")
                        };
                        let _ = app.hub.flow_record_stage_event(
                            ws_id,
                            StageFlowEvent {
                                timestamp: 0,
                                stage: stage.to_string(),
                                from_step: 3,
                                to_step: 4,
                                kind: StageFlowKind::StageDeliver,
                                actor: "user".to_string(),
                                note,
                            },
                        );
                    }
                    if push_ok && app.show_archive_modal {
                        app.archive_irreversible_executed = true;
                        app.archive_modal_confirm_step = ArchiveConfirmStep::ArchivedPushed;
                    }
                    if let Some(push_res) = push_opt {
                        app.set_notice(
                            !push_res.success,
                            format!("[{rn}] {summary}；{}", push_res.summary),
                            cx,
                        );
                    } else {
                        app.set_notice(false, format!("[{rn}] {summary}"), cx);
                    }
                    cx.notify();
                }
                Err(e) => {
                    app.busy_git_repos.remove(&repo_name_for_err);
                    app.set_notice(true, format!("[{repo_name_for_err}] 提交失败: {e:#}"), cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn init_openspec_in_workspace(&mut self, cx: &mut Context<Self>) {
        let Some((ws_cwd, _, _)) = self.active_workspace_ctx_paths() else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        match init_openspec_repo(&ws_cwd) {
            Ok(msg) => {
                self.openspec_selected_root = Some(ws_cwd);
                self.refresh_openspec_snapshot(cx);
                self.set_notice(false, msg, cx);
            }
            Err(e) => self.set_notice(true, format!("初始化 OpenSpec 失败: {e:#}"), cx),
        }
    }

    /// 收集当前工作区的全部待校验根目录与多仓子变更目录
    fn collect_workspace_openspec_roots(
        &self,
        ws_id: WorkspaceId,
        root: &Path,
        change: &str,
    ) -> (Vec<(String, PathBuf, String)>, Vec<PathBuf>) {
        let main_label = root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("spec-root")
            .to_string();
        let main_change_dir = root.join("openspec").join("changes").join(change);
        let mut roots = vec![(main_label, root.to_path_buf(), change.to_string())];
        let mut extra_dirs = Vec::new();

        let flow_cfg = self.hub.workspace_flow_config(ws_id);
        let ws_opt = self.active_workspace();
        let change_id = ws_opt
            .as_ref()
            .and_then(|w| w.worktree_spec())
            .and_then(|s| s.change_id.clone())
            .or(flow_cfg.change_id);

        if let Some(spec) = ws_opt.as_ref().and_then(|w| w.worktree_spec()) {
            for r in spec.business_repos() {
                if let Some(sub_dir) =
                    find_subrepo_change_dir(&r.worktree_path, change, change_id.as_deref())
                    && sub_dir != main_change_dir
                    && let Some(sub_chg_name) = sub_dir.file_name().and_then(|s| s.to_str())
                {
                    roots.push((
                        r.repo_name.clone(),
                        r.worktree_path.clone(),
                        sub_chg_name.to_string(),
                    ));
                    if !extra_dirs.contains(&sub_dir) {
                        extra_dirs.push(sub_dir);
                    }
                }
            }
        }
        (roots, extra_dirs)
    }

    /// 后台异步多仓 OpenSpec 校验，写入工作区缓存报告与最新文件指纹
    pub fn validate_openspec_action(&mut self, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        if self.busy_validate_ws.contains(&ws_id) {
            return;
        }
        let Some((root, change)) = self
            .openspec_snapshot
            .as_ref()
            .and_then(|s| Some((s.spec_root.clone()?, s.selected_change.clone()?)))
        else {
            self.set_notice(true, "请先选择一个 OpenSpec 变更", cx);
            return;
        };
        let (roots, extra_dirs) = self.collect_workspace_openspec_roots(ws_id, &root, &change);
        self.busy_validate_ws.insert(ws_id);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let (rep, fp) = cx
                .background_executor()
                .spawn(async move {
                    let rep = validate_openspec_workspace(&roots);
                    let fp = compute_change_dir_fingerprint_multi(&root, &change, &extra_dirs);
                    (rep, fp)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.busy_validate_ws.remove(&ws_id);
                let ok = rep.all_ok;
                app.board_validate_reports.insert(
                    ws_id,
                    ValidateReportState {
                        ok,
                        report: rep.merged_report,
                        fingerprint: fp,
                        stale: false,
                    },
                );
                app.set_notice(
                    !ok,
                    if ok {
                        "OpenSpec 多仓校验全部通过"
                    } else {
                        "OpenSpec 校验发现问题，请查看详细报告"
                    },
                    cx,
                );
                cx.notify();
            });
        })
        .detach();
    }

    /// 多仓/单仓后台异步有序归档（业务子仓 -> 需求总仓；总仓无 specs/ 自动 skip_specs=true）
    pub fn ship_archive_workspace_specs(&mut self, cx: &mut Context<Self>) {
        self.ship_archive_workspace_specs_ex(false, cx);
    }

    /// 多仓/单仓后台异步有序归档（支持显式 `force_skip_specs` 跳过 specs 合并直接归档变更目录）
    pub fn ship_archive_workspace_specs_ex(
        &mut self,
        force_skip_specs: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        if self.busy_archive_ws.contains(&ws_id) {
            return;
        }
        let Some((root, change)) = self
            .openspec_snapshot
            .as_ref()
            .and_then(|s| Some((s.spec_root.clone()?, s.selected_change.clone()?)))
        else {
            self.set_notice(true, "当前工作区未绑定活跃 OpenSpec 变更", cx);
            return;
        };

        let main_change_dir = root.join("openspec").join("changes").join(&change);
        let hub_proposal_path = {
            let p = main_change_dir.join("proposal.md");
            p.is_file().then_some(p)
        };
        let flow_cfg = self.hub.workspace_flow_config(ws_id);
        let ws_opt = self.active_workspace();
        let change_id = ws_opt
            .as_ref()
            .and_then(|w| w.worktree_spec())
            .and_then(|s| s.change_id.clone())
            .or(flow_cfg.change_id);

        let biz_candidates: Vec<(String, PathBuf, Option<String>, bool)> =
            if let Some(spec) = ws_opt.as_ref().and_then(|w| w.worktree_spec()) {
                spec.business_repos()
                    .into_iter()
                    .filter_map(|r| {
                        if let Some(sub_dir) =
                            find_subrepo_change_dir(&r.worktree_path, &change, change_id.as_deref())
                            && sub_dir != main_change_dir
                            && let Some(sub_chg_name) = sub_dir.file_name().and_then(|s| s.to_str())
                        {
                            let sub_has_specs = sub_dir.join("specs").is_dir();
                            Some((
                                r.repo_name.clone(),
                                r.worktree_path.clone(),
                                Some(sub_chg_name.to_string()),
                                force_skip_specs || !sub_has_specs,
                            ))
                        } else if !same_normalized_path(&r.worktree_path, &root) {
                            Some((
                                r.repo_name.clone(),
                                r.worktree_path.clone(),
                                None,
                                true,
                            ))
                        } else {
                            None
                        }
                    })
                    .collect()
            } else {
                Vec::new()
            };

        let hub_label = root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("spec-hub")
            .to_string();
        let hub_has_specs = main_change_dir.join("specs").is_dir();
        let root_bg = root.clone();
        let main_change_dir_check = main_change_dir.clone();

        self.busy_archive_ws.insert(ws_id);
        self.last_archive_report = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let report = cx
                .background_executor()
                .spawn(async move {
                    let mut inputs: Vec<RepoArchiveBranchInput> = Vec::new();
                    let mut has_biz_subrepos = false;
                    for (rname, rpath, chg_dir_opt, skip_specs) in biz_candidates {
                        let include = chg_dir_opt.is_some()
                            || repo_has_commits_ahead_of_default(&rpath);
                        if include {
                            has_biz_subrepos = true;
                            inputs.push(RepoArchiveBranchInput {
                                repo_name: rname,
                                repo_path: rpath,
                                change_dir_name: chg_dir_opt,
                                change_slug: change.clone(),
                                hub_proposal_path: hub_proposal_path.clone(),
                                is_spec_hub: false,
                                skip_specs,
                            });
                        }
                    }
                    inputs.push(RepoArchiveBranchInput {
                        repo_name: hub_label,
                        repo_path: root_bg,
                        change_dir_name: Some(change),
                        change_slug: String::new(),
                        hub_proposal_path,
                        is_spec_hub: has_biz_subrepos,
                        skip_specs: force_skip_specs || !hub_has_specs,
                    });
                    // 修正总仓 change_slug 保持与 change_dir_name 一致
                    if let Some(last) = inputs.last_mut()
                        && last.change_slug.is_empty()
                    {
                        last.change_slug = last.change_dir_name.clone().unwrap_or_default();
                    }
                    archive_openspec_workspace_with_branches(&inputs)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.busy_archive_ws.remove(&ws_id);
                let all_ok = report.all_ok;
                app.last_archive_report = Some(report.clone());
                if all_ok {
                    app.archive_irreversible_executed = true;
                    app.archive_modal_confirm_step = ArchiveConfirmStep::ArchivedPushed;
                    let _ = app.hub.flow_record_stage_event(
                        ws_id,
                        StageFlowEvent {
                            timestamp: 0,
                            stage: "archive".to_string(),
                            from_step: 1,
                            to_step: 2,
                            kind: StageFlowKind::Advance,
                            actor: "user".to_string(),
                            note: format!(
                                "完成 {} 个仓库 OpenSpec 归档与知识沉淀",
                                report.results.len()
                            ),
                        },
                    );
                    // 非 Git 目录原地归档已移走 changes/<slug> 时重置为 Scratch；Git 分支归档保留原分支上下文
                    if !main_change_dir_check.is_dir() {
                        app.openspec_selected_change = None;
                        app.board_validate_reports.remove(&ws_id);
                        app.board_dispatch_state.remove(&ws_id);
                        app.board_apply_dispatch_state.remove(&ws_id);
                        app.last_tasks_poll_hash.remove(&ws_id);
                        app.board_selected_artifact_id = None;
                        app.board_selected_artifact_file = None;
                        let mut cfg = app.hub.workspace_flow_config(ws_id);
                        cfg.active_change = None;
                        cfg.mode = FlowMode::Scratch;
                        app.hub.set_workspace_flow_config(ws_id, cfg);
                    }
                    app.refresh_openspec_snapshot(cx);
                    app.refresh_rail_spec_overview(cx);
                    app.refresh_diffs(cx);
                    let mr_cnt = report
                        .results
                        .iter()
                        .filter(|r| r.mr_url.is_some())
                        .count();
                    let notice = if mr_cnt > 0 {
                        format!(
                            "全部 {} 个仓库已生成 openspec-archive/ 分支、完成知识沉淀并创建 {} 个 MR，请开发确认合并",
                            report.results.len(),
                            mr_cnt
                        )
                    } else {
                        format!(
                            "全部 {} 个仓库已完成归档分支创建、知识沉淀与推送",
                            report.results.len()
                        )
                    };
                    app.set_notice(false, notice, cx);
                } else {
                    let failed: Vec<String> = report
                        .results
                        .iter()
                        .filter(|r| !r.ok)
                        .map(|r| format!("{}: {}", r.repo_name, r.message))
                        .collect();
                    app.refresh_openspec_snapshot(cx);
                    app.refresh_diffs(cx);
                    app.set_notice(
                        true,
                        format!(
                            "部分仓库归档失败（已自动中止并回滚现场）: {}",
                            failed.join("；")
                        ),
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn archive_openspec_action(&mut self, cx: &mut Context<Self>) {
        self.ship_archive_workspace_specs(cx);
    }

    fn resolve_active_spec_root_and_change(&self, ws_id: WorkspaceId) -> Option<(PathBuf, String)> {
        self.openspec_snapshot
            .as_ref()
            .and_then(|s| Some((s.spec_root.clone()?, s.selected_change.clone()?)))
            .or_else(|| {
                let cfg = self.hub.workspace_flow_config(ws_id);
                if cfg.mode != FlowMode::Scratch {
                    Some((cfg.spec_root?, cfg.active_change?))
                } else {
                    None
                }
            })
    }

    fn collect_active_business_repos_and_change_id(
        &self,
        ws_id: WorkspaceId,
    ) -> (Vec<(String, PathBuf)>, Option<String>) {
        let flow_cfg = self.hub.workspace_flow_config(ws_id);
        let ws_opt = self.active_workspace();
        let spec_opt = ws_opt.as_ref().and_then(|w| w.worktree_spec());
        let cid = spec_opt
            .and_then(|s| s.change_id.clone())
            .or(flow_cfg.change_id);
        let mut repos = spec_opt
            .map(|s| {
                s.business_repos()
                    .into_iter()
                    .map(|r| (r.repo_name.clone(), r.worktree_path.clone()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if repos.is_empty()
            && spec_opt.is_none()
            && let Some(proj) = self.active_project()
            && let Some(ws) = ws_opt
            && proj.discovered_repos.len() <= 1
        {
            let eff = ws.effective_dir(&proj).to_path_buf();
            repos.push((proj.name.clone(), eff));
        }
        (repos, cid)
    }

    fn collect_workspace_git_diff_stat(&self, ws_id: WorkspaceId) -> String {
        let mut candidates: Vec<(String, PathBuf)> = Vec::new();
        if let Some(ws) = self.active_workspace() {
            if let Some(spec) = ws.worktree_spec() {
                for r in &spec.mounted_repos {
                    candidates.push((r.repo_name.clone(), r.worktree_path.clone()));
                }
            } else if let Some(proj) = self.active_project() {
                if proj.discovered_repos.is_empty() {
                    candidates.push((proj.name.clone(), ws.effective_dir(&proj).to_path_buf()));
                } else {
                    for r in &proj.discovered_repos {
                        candidates.push((r.name.clone(), r.abs_path.clone()));
                    }
                }
            }
        }
        let mut blocks = Vec::new();
        let mut seen: Vec<PathBuf> = Vec::new();
        for (name, path) in candidates {
            if seen.iter().any(|p| same_normalized_path(p, &path)) {
                continue;
            }
            seen.push(path.clone());
            let is_git = Command::new("git")
                .arg("-C")
                .arg(&path)
                .args(["rev-parse", "--is-inside-work-tree"])
                .output()
                .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "true");
            if !is_git {
                continue;
            }
            let diff_stat = Command::new("git")
                .arg("-C")
                .arg(&path)
                .args(["diff", "--stat", "HEAD"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_default();
            let status_short = Command::new("git")
                .arg("-C")
                .arg(&path)
                .args(["status", "--short"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_default();
            if !diff_stat.is_empty() || !status_short.is_empty() {
                let mut part = format!("### {name}");
                if !diff_stat.is_empty() {
                    part.push('\n');
                    part.push_str(&diff_stat);
                }
                if !status_short.is_empty() {
                    part.push_str("\n状态:\n");
                    part.push_str(&status_short);
                }
                blocks.push(part);
            }
        }
        let _ = ws_id;
        blocks.join("\n\n")
    }

    fn format_tasks_status_summary(&self, ws_id: WorkspaceId) -> String {
        let tasks = self.active_flow_tasks(ws_id);
        if tasks.is_empty() {
            return String::new();
        }
        let todo = tasks.iter().filter(|t| t.status == SwarmTaskStatus::Todo).count();
        let doing = tasks.iter().filter(|t| t.status == SwarmTaskStatus::Doing).count();
        let review = tasks.iter().filter(|t| t.status == SwarmTaskStatus::Review).count();
        let done = tasks.iter().filter(|t| t.status == SwarmTaskStatus::Done).count();
        let stale = tasks.iter().filter(|t| t.stale).count();
        let mut lines = vec![format!(
            "总计 {} 条（Todo {}, Doing {}, Review {}, Done {}, Stale {}）：",
            tasks.len(),
            todo,
            doing,
            review,
            done,
            stale
        )];
        for t in tasks.iter().take(100) {
            let status_str = match t.status {
                SwarmTaskStatus::Todo => "[ ] Todo",
                SwarmTaskStatus::Doing => "[~] Doing",
                SwarmTaskStatus::Review => "[?] Review",
                SwarmTaskStatus::Done => "[x] Done",
            };
            let stale_tag = if t.stale { " [stale]" } else { "" };
            lines.push(format!(
                "- {status_str} #{} ({}) {}{stale_tag}",
                t.key, t.group, t.title
            ));
        }
        if tasks.len() > 100 {
            lines.push(format!("... 其余 {} 条任务已省略", tasks.len() - 100));
        }
        lines.join("\n")
    }

    fn resolve_planner_or_active_non_shell(
        &mut self,
        ws_id: WorkspaceId,
        choice: &BoardSessionChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(String, bool)> {
        self.resolve_board_dispatch_terminal(ws_id, BoardDispatchRole::Planner, choice, window, cx)
    }

    /// 延迟按需将选定规范路径下最新 `proposal.md` 同步复制到各目标业务仓变更目录（同路径自动跳过）
    fn sync_active_proposal_to_business_repos(&mut self) -> anyhow::Result<Vec<PathBuf>> {
        let Some(ws_id) = self.active_workspace_id else {
            anyhow::bail!("请先选择工作区");
        };
        let Some((spec_root, slug)) = self.resolve_active_spec_root_and_change(ws_id) else {
            anyhow::bail!("当前工作区未绑定活跃 OpenSpec 变更");
        };
        let prop_file = spec_root
            .join("openspec")
            .join("changes")
            .join(&slug)
            .join("proposal.md");
        if !prop_file.is_file() {
            return Ok(Vec::new());
        }
        let (repos, change_id) = self.collect_active_business_repos_and_change_id(ws_id);
        if repos.is_empty() {
            return Ok(Vec::new());
        }
        sync_proposal_to_target_repos(&spec_root, &slug, &repos, change_id.as_deref())
    }

    pub fn dispatch_openspec_phase_to_ai(
        &mut self,
        phase_or_artifact: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let Some((root, change)) = self
            .openspec_snapshot
            .as_ref()
            .and_then(|s| Some((s.spec_root.clone()?, s.selected_change.clone()?)))
        else {
            self.set_notice(true, "请先选择一个 OpenSpec 变更", cx);
            return;
        };
        if !root.join("openspec").join("changes").join(&change).is_dir() {
            self.set_notice(true, format!("未找到 OpenSpec 变更目录: {change}"), cx);
            return;
        }
        let is_design_sync_stage = matches!(
            phase_or_artifact.as_str(),
            "overall-design" | "design" | "specs" | "tasks" | "test-plan"
        );
        if is_design_sync_stage && let Err(e) = self.sync_active_proposal_to_business_repos() {
            self.set_notice(true, format!("同步 proposal.md 至目标业务仓失败: {e:#}"), cx);
            return;
        }
        let role = if phase_or_artifact == "apply" {
            BoardDispatchRole::Implementer
        } else {
            BoardDispatchRole::Planner
        };
        let choice = self.board_dispatch_session_for(ws_id);
        let phase_for_state = phase_or_artifact.clone();
        let (business_repos, _primary_repo, change_id) = {
            let flow_cfg = self.hub.workspace_flow_config(ws_id);
            let spec_opt = self
                .active_workspace()
                .and_then(|w| w.worktree_spec().cloned());
            let cid = spec_opt
                .as_ref()
                .and_then(|s| s.change_id.clone())
                .or(flow_cfg.change_id);
            let primary = spec_opt.as_ref().and_then(|s| s.resolved_primary_repo());
            let mut repos = spec_opt
                .map(|s| {
                    s.mounted_repos
                        .into_iter()
                        .filter(|r| !r.is_spec_hub)
                        .map(|r| (r.repo_name, r.worktree_path))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            if phase_or_artifact == "overall-design"
                && let Some(pname) = primary.as_deref()
                && let Some(idx) = repos.iter().position(|(n, _)| n == pname)
                && idx > 0
            {
                let item = repos.remove(idx);
                repos.insert(0, item);
            }
            (repos, primary, cid)
        };
        let prompt_dir = arbiter_home()
            .join("workspaces")
            .join(ws_id.to_string())
            .join("prompts");
        let scope_ctx = self.build_repo_scope_dispatch_context(ws_id);
        let root_for_title = root.clone();
        let change_for_title = change.clone();
        let wh = window.window_handle();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    prepare_openspec_stage_dispatch_ex_with_scope(
                        &root,
                        &change,
                        &phase_or_artifact,
                        &prompt_dir,
                        None,
                        &business_repos,
                        change_id.as_deref(),
                        scope_ctx.as_ref(),
                    )
                })
                .await;
            let _ = wh.update(cx, |_, window, cx| {
                let _ = this.update(cx, |app, cx| match res {
                    Ok((_, short_msg)) => {
                        let Some((target_agent, newly_spawned)) = app
                            .resolve_board_dispatch_terminal(ws_id, role, &choice, window, cx)
                        else {
                            return;
                        };
                        if newly_spawned {
                            app.active_tab = MainTab::Swarm;
                            app.activate_workspace_terminal(ws_id, Some(target_agent.clone()));
                            let fh =
                                app.ensure_terminal_focus_handle(ws_id, &target_agent, cx);
                            fh.focus(window, cx);
                        }
                        match app
                            .hub
                            .dispatch_human_message(ws_id, &target_agent, short_msg)
                        {
                            Ok(()) => {
                                let phase_cn = match phase_for_state.as_str() {
                                    "proposal" => "需求提案",
                                    "overall-design" => "全局方案",
                                    "design" => "技术方案",
                                    "specs" => "协议规范",
                                    "tasks" => "任务拆分",
                                    "test-plan" => "自测计划",
                                    "apply" => "并行开发",
                                    other => other,
                                };
                                let state = OpenSpecDispatchState {
                                    active_phase: Some(phase_for_state.clone()),
                                    target_agent: Some(target_agent.clone()),
                                    dispatched_at: now_unix_i64(),
                                    ..Default::default()
                                };
                                if phase_for_state == "apply" {
                                    app.board_apply_dispatch_state.insert(ws_id, state);
                                } else {
                                    app.board_dispatch_state.insert(ws_id, state);
                                }
                                let zh_title = app.resolve_change_display_title(
                                    Some(&root_for_title),
                                    &change_for_title,
                                );
                                app.maybe_set_auto_chinese_session_title(
                                    ws_id,
                                    &target_agent,
                                    format!("{phase_cn} · {zh_title}"),
                                );
                                if is_design_sync_stage {
                                    let _ = app.hub.flow_set_design_sync_in_progress(ws_id, true);
                                }
                                if newly_spawned {
                                    app.set_notice(
                                        false,
                                        format!(
                                            "已自动启动 @{target_agent} 并排队派发阶段指令（CLI 就绪后自动开始）"
                                        ),
                                        cx,
                                    );
                                } else {
                                    app.set_notice(
                                        false,
                                        format!("已派发阶段指令给 @{target_agent}"),
                                        cx,
                                    );
                                }
                            }
                            Err(e) => app.set_notice(true, format!("派发失败: {e:#}"), cx),
                        }
                        cx.notify();
                    }
                    Err(e) => app.set_notice(true, format!("构造阶段指令失败: {e:#}"), cx),
                });
            });
        })
        .detach();
    }

    /// 一次性派发「技术方案 + 协议(specs) + 任务清单 + 自测计划」（多仓含主仓全局方案与只读参考仓）
    pub fn dispatch_openspec_plan_bundle(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_openspec_plan_bundle_inner(None, false, window, cx);
    }

    pub fn dispatch_openspec_plan_bundle_inner(
        &mut self,
        user_brief: Option<String>,
        bypass_precheck: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let Some((root, change)) = self
            .openspec_snapshot
            .as_ref()
            .and_then(|s| Some((s.spec_root.clone()?, s.selected_change.clone()?)))
        else {
            self.set_notice(true, "请先选择一个 OpenSpec 变更", cx);
            return;
        };
        if !root.join("openspec").join("changes").join(&change).is_dir() {
            self.set_notice(true, format!("未找到 OpenSpec 变更目录: {change}"), cx);
            return;
        }
        let is_worktree = self
            .active_workspace()
            .is_some_and(|w| w.is_worktree());

        let scope_ctx = self.build_repo_scope_dispatch_context(ws_id);
        let project_opt = self.active_project();
        let (business_repos, ref_repos, primary_repo, change_id) = {
            let flow_cfg = self.hub.workspace_flow_config(ws_id);
            let spec_opt = self
                .active_workspace()
                .and_then(|w| w.worktree_spec().cloned());
            let cid = spec_opt
                .as_ref()
                .and_then(|s| s.change_id.clone())
                .or(flow_cfg.change_id);
            let primary = spec_opt.as_ref().and_then(|s| s.resolved_primary_repo());
            let repos = spec_opt
                .as_ref()
                .map(|s| {
                    s.business_repos()
                        .into_iter()
                        .map(|r| (r.repo_name.clone(), r.worktree_path.clone()))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let refs = spec_opt
                .as_ref()
                .zip(project_opt.as_ref())
                .map(|(s, proj)| {
                    s.ref_repos
                        .iter()
                        .filter_map(|rname| {
                            proj.discovered_repos
                                .iter()
                                .find(|m| m.name == *rname)
                                .map(|m| (m.name.clone(), m.abs_path.clone()))
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            (repos, refs, primary, cid)
        };

        if is_worktree && !bypass_precheck {
            let prop_path = root
                .join("openspec")
                .join("changes")
                .join(&change)
                .join("proposal.md");
            let proposal_content = fs::read_to_string(&prop_path).unwrap_or_default();
            let unmounted_non_ref: Vec<CandidateRepoInfo> = scope_ctx
                .as_ref()
                .map(|c| {
                    c.candidate_repos
                        .iter()
                        .filter(|r| !r.is_ref_repo)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            let precheck = precheck_plan_repos(
                business_repos.len(),
                &proposal_content,
                &unmounted_non_ref,
            );
            if precheck.zero_business_repos {
                self.board_sub_view = BoardSubView::Design;
                self.show_design_repo_adjust_popover = true;
                self.set_notice(
                    true,
                    "当前 Worktree 未挂载任何业务子仓，请先挂载至少 1 个业务子仓",
                    cx,
                );
                cx.notify();
                return;
            }
            if !precheck.mentioned_unmounted_repos.is_empty() {
                let selected_repos = precheck
                    .mentioned_unmounted_repos
                    .iter()
                    .map(|c| c.name.clone())
                    .collect::<HashSet<_>>();
                self.board_sub_view = BoardSubView::Design;
                self.plan_precheck_prompt = Some(PlanPrecheckPrompt {
                    ws_id,
                    candidates: precheck.mentioned_unmounted_repos,
                    selected_repos,
                    user_brief,
                });
                cx.notify();
                return;
            }
        }
        self.plan_precheck_prompt = None;

        if let Err(e) = self.sync_active_proposal_to_business_repos() {
            self.set_notice(true, format!("同步 proposal.md 至目标业务仓失败: {e:#}"), cx);
            return;
        }
        let choice = self.board_dispatch_session_for(ws_id);
        let prompt_dir = arbiter_home()
            .join("workspaces")
            .join(ws_id.to_string())
            .join("prompts");
        let root_for_title = root.clone();
        let change_for_title = change.clone();
        let wh = window.window_handle();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    prepare_openspec_plan_bundle_dispatch_with_scope(
                        &root,
                        &change,
                        &prompt_dir,
                        user_brief.as_deref(),
                        &business_repos,
                        &ref_repos,
                        primary_repo.as_deref(),
                        change_id.as_deref(),
                        scope_ctx.as_ref(),
                    )
                })
                .await;
            let _ = wh.update(cx, |_, window, cx| {
                let _ = this.update(cx, |app, cx| match res {
                    Ok((_, short_msg)) => {
                        let Some((target_agent, newly_spawned)) = app
                            .resolve_board_dispatch_terminal(
                                ws_id,
                                BoardDispatchRole::Planner,
                                &choice,
                                window,
                                cx,
                            )
                        else {
                            return;
                        };
                        if newly_spawned {
                            app.active_tab = MainTab::Swarm;
                            app.activate_workspace_terminal(ws_id, Some(target_agent.clone()));
                            let fh =
                                app.ensure_terminal_focus_handle(ws_id, &target_agent, cx);
                            fh.focus(window, cx);
                        }
                        match app
                            .hub
                            .dispatch_human_message(ws_id, &target_agent, short_msg)
                        {
                            Ok(()) => {
                                app.board_dispatch_state.insert(
                                    ws_id,
                                    OpenSpecDispatchState {
                                        active_phase: Some("plan_bundle".to_string()),
                                        target_agent: Some(target_agent.clone()),
                                        dispatched_at: now_unix_i64(),
                                        ..Default::default()
                                    },
                                );
                                let zh_title = app.resolve_change_display_title(
                                    Some(&root_for_title),
                                    &change_for_title,
                                );
                                app.maybe_set_auto_chinese_session_title(
                                    ws_id,
                                    &target_agent,
                                    format!("方案规划 · {zh_title}"),
                                );
                                let _ = app.hub.flow_set_design_sync_in_progress(ws_id, true);
                                if newly_spawned {
                                    app.set_notice(
                                        false,
                                        format!(
                                            "已自动启动 @{target_agent} 并派发一体化规划指令（CLI 就绪后自动开始）"
                                        ),
                                        cx,
                                    );
                                } else {
                                    app.set_notice(
                                        false,
                                        format!("已派发一体化规划指令给 @{target_agent}"),
                                        cx,
                                    );
                                }
                            }
                            Err(e) => app.set_notice(true, format!("派发失败: {e:#}"), cx),
                        }
                        cx.notify();
                    }
                    Err(e) => app.set_notice(true, format!("构造一体化规划指令失败: {e:#}"), cx),
                });
            });
        })
        .detach();
    }

    /// 需求变更后增量重算技术方案与任务：延迟同步最新 `proposal.md` 至业务仓、注入精确 Diff、刷新基线并自动触发校验
    pub fn trigger_incremental_design_recompute(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let Some((root, change)) = self.resolve_active_spec_root_and_change(ws_id) else {
            self.set_notice(true, "请先选择一个 OpenSpec 变更", cx);
            return;
        };
        if !root.join("openspec").join("changes").join(&change).is_dir() {
            self.set_notice(true, format!("未找到 OpenSpec 变更目录: {change}"), cx);
            return;
        }
        if let Err(e) = self.sync_active_proposal_to_business_repos() {
            self.set_notice(true, format!("同步 proposal.md 至目标业务仓失败: {e:#}"), cx);
            return;
        }

        let prop_path = root
            .join("openspec")
            .join("changes")
            .join(&change)
            .join("proposal.md");
        let current_content = fs::read_to_string(&prop_path).unwrap_or_default();
        let flow_cfg = self.hub.workspace_flow_config(ws_id);
        let overlay = self.hub.flow_get_overlay(ws_id);
        let vinfo = parse_proposal_version_header(&current_content);
        let new_version = vinfo.version.max(overlay.proposal_version).max(1);
        let old_version = if overlay.design_synced_version > 0 {
            overlay.design_synced_version
        } else {
            overlay
                .proposal_baseline
                .as_ref()
                .map(|b| b.version)
                .unwrap_or(1)
        };

        let old_snap = self
            .hub
            .flow_read_proposal_baseline_snapshot(ws_id)
            .unwrap_or_default();
        let mut diff_unified = compute_proposal_line_diff(&old_snap, &current_content).unified;
        if diff_unified.trim().is_empty()
            && let Some(ext) = self
                .external_proposal_drift
                .as_ref()
                .filter(|d| !d.diff_unified.trim().is_empty())
        {
            diff_unified = ext.diff_unified.clone();
        }
        if diff_unified.trim().is_empty() && !flow_cfg.amendments.is_empty() {
            let recent: Vec<String> = flow_cfg
                .amendments
                .iter()
                .filter(|a| a.proposal_version > old_version || a.proposal_version == 0)
                .map(|a| format!("- [Rev {} · v{}] {}", a.revision, a.proposal_version, a.reason))
                .collect();
            if !recent.is_empty() {
                diff_unified = format!("近期需求变更说明：\n{}", recent.join("\n"));
            }
        }

        let git_diff_stat = self.collect_workspace_git_diff_stat(ws_id);
        let tasks_summary = self.format_tasks_status_summary(ws_id);
        let (business_repos, change_id) = self.collect_active_business_repos_and_change_id(ws_id);
        let primary_repo = self
            .active_workspace()
            .and_then(|w| w.worktree_spec().cloned())
            .and_then(|s| s.resolved_primary_repo());
        let scope_ctx = self.build_repo_scope_dispatch_context(ws_id);
        let choice = self.board_dispatch_session_for(ws_id);
        let root_for_title = root.clone();
        let change_for_title = change.clone();
        let wh = window.window_handle();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    prepare_openspec_incremental_recompute_dispatch_with_scope(
                        Some(&root),
                        &change,
                        old_version,
                        new_version,
                        &diff_unified,
                        &git_diff_stat,
                        &tasks_summary,
                        &business_repos,
                        primary_repo.as_deref(),
                        change_id.as_deref(),
                        scope_ctx.as_ref(),
                    )
                })
                .await;
            let _ = wh.update(cx, |_, window, cx| {
                let _ = this.update(cx, |app, cx| match res {
                    Ok((_, short_msg)) => {
                        let Some((target_agent, newly_spawned)) = app
                            .resolve_board_dispatch_terminal(
                                ws_id,
                                BoardDispatchRole::Planner,
                                &choice,
                                window,
                                cx,
                            )
                        else {
                            return;
                        };
                        if newly_spawned {
                            app.active_tab = MainTab::Swarm;
                            app.activate_workspace_terminal(ws_id, Some(target_agent.clone()));
                            let fh =
                                app.ensure_terminal_focus_handle(ws_id, &target_agent, cx);
                            fh.focus(window, cx);
                        }
                        match app
                            .hub
                            .dispatch_human_message(ws_id, &target_agent, short_msg)
                        {
                            Ok(()) => {
                                app.board_dispatch_state.insert(
                                    ws_id,
                                    OpenSpecDispatchState {
                                        active_phase: Some("incremental_recompute".to_string()),
                                        target_agent: Some(target_agent.clone()),
                                        dispatched_at: now_unix_i64(),
                                        ..Default::default()
                                    },
                                );
                                let zh_title = app.resolve_change_display_title(
                                    Some(&root_for_title),
                                    &change_for_title,
                                );
                                app.maybe_set_auto_chinese_session_title(
                                    ws_id,
                                    &target_agent,
                                    format!("增量重算 · {zh_title}"),
                                );
                                app.show_external_drift_diff_modal = false;
                                let _ = app.hub.flow_set_design_sync_in_progress(ws_id, true);
                                app.set_notice(
                                    false,
                                    format!(
                                        "已同步最新需求至业务仓并派发增量重算指令给 @{target_agent} (v{old_version} → v{new_version})"
                                    ),
                                    cx,
                                );
                            }
                            Err(e) => app.set_notice(true, format!("派发增量重算失败: {e:#}"), cx),
                        }
                        cx.notify();
                    }
                    Err(e) => app.set_notice(true, format!("构造增量重算指令失败: {e:#}"), cx),
                });
            });
        })
        .detach();
    }

    pub fn is_group_collapsed(&self, key: &str) -> bool {
        self.collapsed_groups.contains(key)
    }

    pub fn toggle_group_collapsed(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.collapsed_groups.remove(&key) {
            self.collapsed_groups.insert(key);
        }
        cx.notify();
    }

    pub fn toggle_ro_ref_expanded(&mut self, ws_id: WorkspaceId, cx: &mut Context<Self>) {
        if !self.expanded_ro_ref.remove(&ws_id) {
            self.expanded_ro_ref.insert(ws_id);
        }
        cx.notify();
    }

    pub fn collapse_all_code_tree(&mut self, cx: &mut Context<Self>) {
        self.expanded_dirs.clear();
        self.expanded_ro_ref.clear();
        if let Some(ws) = self.active_workspace() {
            if let Some(spec) = ws.worktree_spec() {
                for m in &spec.mounted_repos {
                    self.collapsed_groups
                        .insert(format!("wt-repo:{}:{}", ws.id, m.repo_name));
                }
            }
        }
        cx.notify();
    }

    /// 展开代码导航当前工作区目录树（兼容单目录压缩链与深度上限防卡顿）
    pub fn expand_all_code_tree(&mut self, cx: &mut Context<Self>) {
        let (Some(project), Some(ws)) = (self.active_project(), self.active_workspace()) else {
            return;
        };
        let mut roots: Vec<PathBuf> = Vec::new();
        if let Some(spec) = ws.worktree_spec() {
            for m in &spec.mounted_repos {
                self.collapsed_groups
                    .remove(&format!("wt-repo:{}:{}", ws.id, m.repo_name));
                self.expanded_dirs.insert(m.worktree_path.clone());
                roots.push(m.worktree_path.clone());
            }
        } else {
            let eff = ws.effective_dir(&project).to_path_buf();
            self.expanded_dirs.insert(eff.clone());
            roots.push(eff);
        }

        fn compact_chain(start: PathBuf) -> PathBuf {
            let mut cur = start;
            for _ in 0..10 {
                let Ok(entries) = fs::read_dir(&cur) else {
                    break;
                };
                let mut children = Vec::new();
                for e in entries.flatten() {
                    let name = e.file_name().to_string_lossy().to_string();
                    if matches!(
                        name.as_str(),
                        ".git"
                            | ".worktrees"
                            | "target"
                            | "node_modules"
                            | "dist"
                            | "build"
                            | ".DS_Store"
                    ) {
                        continue;
                    }
                    children.push(e.path());
                }
                if children.len() == 1 && children[0].is_dir() {
                    cur = children.into_iter().next().unwrap();
                } else {
                    break;
                }
            }
            cur
        }

        let mut stack: Vec<(PathBuf, usize)> = roots.into_iter().map(|r| (r, 0)).collect();
        let mut count = 0usize;
        while let Some((dir, depth)) = stack.pop() {
            if depth >= 3 || count >= 300 {
                continue;
            }
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                if count >= 300 {
                    break;
                }
                let p = entry.path();
                if !p.is_dir() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                if matches!(
                    name.as_str(),
                    ".git"
                        | ".worktrees"
                        | "target"
                        | "node_modules"
                        | "dist"
                        | "build"
                        | ".DS_Store"
                ) {
                    continue;
                }
                let target = compact_chain(p);
                self.expanded_dirs.insert(target.clone());
                count += 1;
                stack.push((target, depth + 1));
            }
        }
        cx.notify();
    }

    pub fn expand_tree_to_path(&mut self, file: &Path) {
        if let Some(ws) = self.active_workspace()
            && let Some(spec) = ws.worktree_spec()
        {
            for m in &spec.mounted_repos {
                if file.starts_with(&m.worktree_path) {
                    self.collapsed_groups
                        .remove(&format!("wt-repo:{}:{}", ws.id, m.repo_name));
                    self.expanded_dirs.insert(m.worktree_path.clone());
                }
            }
        }
        let mut cur = file.parent();
        let mut depth = 0usize;
        while let Some(dir) = cur {
            if depth > 32 {
                break;
            }
            self.expanded_dirs.insert(dir.to_path_buf());
            cur = dir.parent();
            depth += 1;
        }
    }

    pub fn box_size(&self, key: &'static str, default_w: f32, default_h: f32) -> (f32, f32) {
        self.box_sizes
            .get(key)
            .copied()
            .unwrap_or((default_w, default_h))
    }

    pub fn begin_box_resize(
        &mut self,
        key: &'static str,
        pos: Point<Pixels>,
        default_size: (f32, f32),
        min_size: (f32, f32),
    ) {
        let cur = self.box_size(key, default_size.0, default_size.1);
        self.active_box_resize = Some((key, pos, cur, min_size));
    }

    pub fn begin_floating_term_resize(&mut self, pos: Point<Pixels>) {
        self.active_floating_term_resize = Some((pos, self.floating_term_size));
    }

    pub fn begin_floating_term_drag(&mut self, pos: Point<Pixels>) {
        self.active_floating_term_drag = Some((pos, self.floating_term_offset, false));
    }

    pub fn update_box_resize(
        &mut self,
        pos: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some((start_pos, start_offset, moved)) = &mut self.active_floating_term_drag {
            let dx: f32 = (pos.x - start_pos.x).into();
            let dy: f32 = (pos.y - start_pos.y).into();
            if dx.abs() > 3.0 || dy.abs() > 3.0 {
                *moved = true;
                self.suppress_next_pill_click = true;
            }
            let vp = window.viewport_size();
            let vw: f32 = vp.width.into();
            let vh: f32 = vp.height.into();
            let new_right = (start_offset.0 - dx).clamp(8.0, (vw - 120.0).max(16.0));
            let new_bottom = (start_offset.1 - dy).clamp(8.0, (vh - 80.0).max(38.0));
            self.floating_term_offset = (new_right, new_bottom);
            cx.notify();
            return true;
        }
        if let Some((start_pos, start_size)) = self.active_floating_term_resize {
            let dx: f32 = (pos.x - start_pos.x).into();
            let dy: f32 = (pos.y - start_pos.y).into();
            let new_w = (start_size.0 - dx).clamp(360.0, 1100.0);
            let new_h = (start_size.1 - dy).clamp(200.0, 760.0);
            self.floating_term_size = (new_w, new_h);
            cx.notify();
            return true;
        }
        let Some((key, start_pos, start_size, min_size)) = self.active_box_resize else {
            return false;
        };
        let dx: f32 = (pos.x - start_pos.x).into();
        let dy: f32 = (pos.y - start_pos.y).into();
        let new_w = (start_size.0 + dx * 2.0).clamp(min_size.0, 1400.0);
        let new_h = (start_size.1 + dy * 2.0).clamp(min_size.1, 900.0);
        self.box_sizes.insert(key, (new_w, new_h));
        cx.notify();
        true
    }

    pub fn end_box_resize(&mut self) -> bool {
        let a = self.active_box_resize.take().is_some();
        let b = self.active_floating_term_resize.take().is_some();
        let c = self.active_floating_term_drag.take().is_some();
        a || b || c
    }

    pub fn has_any_index_ready(&self, pid: ProjectId, wid: WorkspaceId) -> bool {
        self.base_indexes.contains_key(&pid) || self.overlay_indexes.contains_key(&wid)
    }

    pub fn index_view_for(&self, pid: ProjectId, wid: WorkspaceId) -> WorkspaceIndexView<'_> {
        let base = self
            .base_indexes
            .get(&pid)
            .map(|a| a.as_ref())
            .unwrap_or(&self.empty_index);
        let overlay = self.overlay_indexes.get(&wid).map(|a| a.as_ref());
        WorkspaceIndexView { base, overlay }
    }

    pub(crate) fn refresh_peek_references_if_active(
        &mut self,
        project_id: ProjectId,
        cx: &mut Context<Self>,
    ) {
        if self.active_project_id == Some(project_id)
            && self.active_workspace_id.is_some()
            && let Some(prev) = self
                .inline_peek
                .as_ref()
                .filter(|p| p.mode == crate::inline_peek::InlinePeekMode::Usages)
        {
            let sym = prev.symbol.clone();
            if !sym.is_empty() {
                self.show_usages_for_symbol(&sym, None, cx);
            }
        }
    }

    pub fn ensure_project_indexed(&mut self, project_id: ProjectId, cx: &mut Context<Self>) {
        if self.base_indexes.contains_key(&project_id)
            || self.indexing_projects.contains(&project_id)
        {
            return;
        }
        let Some(project) = self
            .store
            .lock()
            .ok()
            .and_then(|s| s.get_project(project_id).cloned())
        else {
            return;
        };
        if arbiter_workspace::is_home_root(&project.root_path) {
            self.base_indexes
                .insert(project_id, Arc::new(ProjectBaseIndex::default()));
            return;
        }
        let cache_path = project_base_cache_path(&arbiter_home(), project_id);
        self.indexing_projects.insert(project_id);
        cx.spawn(async move |this, cx| {
            let (cur_fp, cached) = cx
                .background_executor()
                .spawn({
                    let p = project.clone();
                    let cp = cache_path.clone();
                    async move {
                        let fp = compute_project_fingerprint(&p);
                        let c = load_cached_base_index(&cp);
                        (fp, c)
                    }
                })
                .await;

            let mut need_rebuild = true;
            if let Some((cached_fp, store)) = cached {
                need_rebuild = cached_fp != cur_fp;
                let arc_store = Arc::new(store);
                let _ = this.update(cx, |app, cx| {
                    app.base_indexes.insert(project_id, arc_store);
                    app.indexing_projects.remove(&project_id);
                    app.refresh_peek_references_if_active(project_id, cx);
                    app.refresh_active_file_hierarchy_marks(cx);
                    app.refresh_symbol_search_if_waiting(cx);
                    if app.show_global_search {
                        app.run_global_search(cx);
                    }
                    cx.notify();
                });
            }

            if !need_rebuild {
                return;
            }

            let built = cx
                .background_executor()
                .spawn(async move {
                    let store = WorkspaceIndexView::from_project(&project);
                    save_cached_base_index(&cache_path, &cur_fp, &store);
                    Arc::new(store)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.indexing_projects.remove(&project_id);
                app.base_indexes.insert(project_id, built);
                app.refresh_peek_references_if_active(project_id, cx);
                app.refresh_active_file_hierarchy_marks(cx);
                app.refresh_symbol_search_if_waiting(cx);
                if app.show_global_search {
                    app.run_global_search(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn rebuild_overlay_for_workspace(&mut self, ws_id: WorkspaceId, cx: &mut Context<Self>) {
        let Some(ws) = self
            .store
            .lock()
            .ok()
            .and_then(|s| s.get_workspace(ws_id).cloned())
        else {
            return;
        };
        if !ws.is_worktree() {
            self.overlay_indexes
                .entry(ws_id)
                .or_insert_with(|| Arc::new(WorktreeOverlayIndex::default()));
            return;
        }
        let cache_path = workspace_overlay_cache_path(&arbiter_home(), ws_id);
        let has_in_mem = self.overlay_indexes.contains_key(&ws_id);
        cx.spawn(async move |this, cx| {
            let (cur_fp, cached) = cx
                .background_executor()
                .spawn({
                    let w = ws.clone();
                    let cp = cache_path.clone();
                    async move {
                        let fp = compute_overlay_fingerprint(&w);
                        let c = load_cached_overlay_index(&cp);
                        (fp, c)
                    }
                })
                .await;

            let mut need_rebuild = true;
            if let Some((cached_fp, idx)) = cached {
                need_rebuild = cached_fp != cur_fp;
                if !has_in_mem {
                    let arc_idx = Arc::new(idx);
                    let _ = this.update(cx, |app, cx| {
                        app.overlay_indexes.insert(ws_id, arc_idx);
                        app.refresh_active_file_hierarchy_marks(cx);
                        if app.show_global_search {
                            app.run_global_search(cx);
                        }
                        cx.notify();
                    });
                }
            }

            if !need_rebuild {
                return;
            }

            let overlay = cx
                .background_executor()
                .spawn(async move {
                    let idx = WorktreeOverlayIndex::build_for_workspace(&ws);
                    save_cached_overlay_index(&cache_path, &cur_fp, &idx);
                    Arc::new(idx)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.overlay_indexes.insert(ws_id, overlay);
                app.refresh_active_file_hierarchy_marks(cx);
                if app.show_global_search {
                    app.run_global_search(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn is_path_readonly_in_active_ws(&self, path: &Path) -> bool {
        let (Some(proj), Some(ws)) = (self.active_project(), self.active_workspace()) else {
            return true;
        };
        let norm_path = normalize_lexical_path(path);
        if let Some(spec) = ws.worktree_spec() {
            let under_mounted = spec
                .mounted_repos
                .iter()
                .any(|r| norm_path.starts_with(normalize_lexical_path(&r.worktree_path)));
            let under_ws_dir = norm_path.starts_with(normalize_lexical_path(ws.effective_dir(&proj)));
            return !(under_mounted || under_ws_dir);
        }
        !norm_path.starts_with(normalize_lexical_path(&proj.root_path))
            && !norm_path.starts_with(normalize_lexical_path(ws.effective_dir(&proj)))
    }

    pub fn clear_jump_highlights(&mut self, cx: &mut Context<Self>) {
        self.editor_jump_ranges.set(Vec::new(), cx);
        self.editor_jump_gutters.set(Vec::new(), cx);
    }

    /// 聚焦、整行高亮、选中目标词并滚屏居中定位到目标行列（含首帧/布局后二次居中）
    pub fn reveal_editor_target(
        &mut self,
        line: u32,
        col: u32,
        select_word: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.highlighted_jump_line = Some((line, col));
        let (line_start, line_end, word_range_opt, line_height_opt, bounds_h) =
            self.code_editor.update(cx, |editor, cx| {
                let pos = Position::new(line, col);
                editor.unfold_at(pos, cx);
                editor.set_cursor_position(pos, window, cx);
                let text = editor.text().clone();
                let line_start = text.line_start_offset(line as usize);
                let line_end = text
                    .line_end_offset(line as usize)
                    .max(line_start + 1)
                    .min(text.len());
                let target_offset = text.position_to_offset(&pos);
                let wr = text.word_range(target_offset);
                if select_word
                    && let Some(ref r) = wr
                    && !r.is_empty()
                {
                    editor.set_selected_range(r.clone(), cx);
                }
                editor.focus(window, cx);
                let lh = editor.line_height().map(f32::from);
                let bh: f32 = editor.input_bounds().size.height.into();
                editor.refresh(cx);
                (line_start, line_end.max(line_start), wr, lh, bh)
            });

        let mut ranges = Vec::new();
        if line_end > line_start {
            ranges.push(
                RangeDecoration::new(line_start..line_end)
                    .with_style(RangeDecorationStyle::Fill)
                    .with_color(hsla(0.11, 0.90, 0.55, 0.22)),
            );
            ranges.push(
                RangeDecoration::new(line_start..line_end)
                    .with_style(RangeDecorationStyle::Frame)
                    .with_color(hsla(0.10, 0.90, 0.48, 0.85)),
            );
        }
        if let Some(wr) = word_range_opt
            && !wr.is_empty()
        {
            ranges.push(
                RangeDecoration::new(wr)
                    .with_style(RangeDecorationStyle::Fill)
                    .with_color(hsla(0.08, 0.95, 0.52, 0.35)),
            );
        }
        self.editor_jump_ranges.set(ranges, cx);

        let gutter_end = line_end.max(line_start.saturating_add(1));
        self.editor_jump_gutters.set(
            vec![
                GutterDecoration::new(line_start..gutter_end)
                    .with_color(hsla(0.10, 0.92, 0.50, 1.0)),
            ],
            cx,
        );

        let apply_center_scroll = move |editor: &mut EditorState, cx: &mut Context<EditorState>| {
            let lh = editor
                .line_height()
                .map(f32::from)
                .or(line_height_opt)
                .unwrap_or(20.0) as f64;
            let bh = f32::from(editor.input_bounds().size.height).max(bounds_h) as f64;
            let view_h = if bh > 40.0 { bh } else { 420.0 };
            let target_y = ((line as f64) * lh - view_h * 0.35).max(0.0);
            editor.set_scroll_y_f64(-target_y, cx);
        };
        self.code_editor
            .update(cx, |ed, cx| apply_center_scroll(ed, cx));

        let editor_weak = self.code_editor.downgrade();
        window.defer(cx, move |window, cx| {
            if let Some(ed_entity) = editor_weak.upgrade() {
                ed_entity.update(cx, |ed, cx| {
                    apply_center_scroll(ed, cx);
                    ed.focus(window, cx);
                    ed.refresh(cx);
                });
            }
        });
        cx.notify();
    }

    /// 切换主视图标签：进入双栏协同时自动收起外侧工作区栏与代码文件树避免多栏切碎屏幕，退回单栏时自动还原
    pub fn switch_main_tab(
        &mut self,
        next: MainTab,
        _force_collapse_code_tree: bool,
        cx: &mut Context<Self>,
    ) {
        if matches!(next, MainTab::Code | MainTab::Diff) {
            self.ensure_active_index_loaded_if_needed(cx);
            match self.code_sub_mode {
                CodeSubMode::Changes => self.refresh_diffs(cx),
                CodeSubMode::History => {
                    if self.repo_git_statuses.is_empty() {
                        self.refresh_diffs(cx);
                    } else {
                        self.refresh_git_commits_only(cx);
                    }
                }
                CodeSubMode::Files => {}
            }
        }

        if matches!(next, MainTab::Board) {
            self.reload_discovery_records_for_active_ws();
            self.refresh_openspec_snapshot(cx);
            if matches!(
                self.board_sub_view,
                BoardSubView::Requirement | BoardSubView::Design
            ) {
                self.check_external_proposal_drift(false, cx);
            }
        }

        self.board_design_regen_menu_open = false;
        self.stage_action_menu_open = false;
        self.active_tab = next;
    }

    /// 跨文件/跨视图统一定位入口：自动切换文件视图、展开文件树、加载并突出高亮目标行
    pub fn jump_to_file_location(
        &mut self,
        path: &Path,
        line: u32,
        col: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.code_sub_mode = CodeSubMode::Files;
        self.switch_main_tab(MainTab::Code, false, cx);
        self.show_global_search = false;
        self.expand_tree_to_path(path);
        let readonly = self.is_path_readonly_in_active_ws(path);
        self.open_file_at(path, line, col, readonly, true, window, cx);
    }

    /// 将当前编辑器内容、光标位置与预览模式同步回对应打开文件标签
    pub fn sync_current_tab_state(&mut self, cx: &Context<Self>) {
        let Some(cur_path) = self.current_file.clone() else {
            return;
        };
        if self.current_file_kind != OpenFileKind::Text {
            return;
        }
        let (cur_text, pos) = self
            .code_editor
            .read_with(cx, |ed, _| (ed.value().to_string(), ed.cursor_position()));
        let cur_vuri = self.current_virtual_uri.as_deref();
        if let Some(tab) = self
            .open_files
            .iter_mut()
            .find(|t| t.virtual_uri.as_deref() == cur_vuri && t.path == cur_path)
        {
            tab.cursor_line = pos.line;
            tab.cursor_col = pos.character;
            tab.doc_view_mode = self.doc_view_mode;
            if !tab.readonly && tab.virtual_uri.is_none() {
                if cur_text != tab.disk_content {
                    tab.dirty = true;
                    tab.draft_content = Some(cur_text);
                } else {
                    tab.dirty = false;
                    tab.draft_content = None;
                }
            }
        }
    }

    pub fn record_live_nav_entry(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.current_file.clone() else {
            return;
        };
        if self.current_file_kind != OpenFileKind::Text {
            return;
        }
        let pos = self.code_editor.read(cx).cursor_position();
        let readonly = self.current_file_readonly;
        if self.nav_cursor > 0
            && self.nav_cursor <= self.nav_history.len()
            && let Some(prev) = self.nav_history.get(self.nav_cursor - 1)
            && prev.path == path
            && prev.virtual_uri == self.current_virtual_uri
            && prev.line.abs_diff(pos.line) <= 2
        {
            return;
        }
        if self.nav_cursor < self.nav_history.len() {
            self.nav_history.truncate(self.nav_cursor);
        }
        self.nav_history.push(NavEntry {
            path,
            virtual_uri: self.current_virtual_uri.clone(),
            line: pos.line,
            col: pos.character,
            readonly,
        });
        if self.nav_history.len() > 80 {
            let extra = self.nav_history.len() - 80;
            self.nav_history.drain(0..extra);
        }
        self.nav_cursor = self.nav_history.len();
    }

    pub fn refresh_active_file_hierarchy_marks(&mut self, cx: &mut Context<Self>) {
        self.current_file_hierarchy_marks.clear();
        let Some(path) = self.current_file.clone() else {
            self.editor_hierarchy_gutters.set(Vec::new(), cx);
            return;
        };
        if self.current_file_kind != OpenFileKind::Text {
            self.editor_hierarchy_gutters.set(Vec::new(), cx);
            return;
        }
        let (Some(pid), Some(wid)) = (self.active_project_id, self.active_workspace_id) else {
            self.editor_hierarchy_gutters.set(Vec::new(), cx);
            return;
        };
        if !self.has_any_index_ready(pid, wid) {
            self.editor_hierarchy_gutters.set(Vec::new(), cx);
            return;
        }
        let view = self.index_view_for(pid, wid);
        let defs = view.defs_in_file(&path);
        let marks = view.compute_file_hierarchy_marks(&path, &defs);
        if marks.is_empty() {
            self.editor_hierarchy_gutters.set(Vec::new(), cx);
            return;
        }
        let decorations: Vec<GutterDecoration> = self.code_editor.read_with(cx, |editor, _| {
            let text = editor.text();
            let text_len = text.len();
            marks
                .iter()
                .filter_map(|m| {
                    let row0 = m.line.saturating_sub(1) as usize;
                    let start = text.line_start_offset(row0);
                    if start >= text_len && text_len > 0 {
                        return None;
                    }
                    let end = text
                        .line_end_offset(row0)
                        .max(start.saturating_add(1))
                        .min(text_len.max(1));
                    let color = match m.kind {
                        HierarchyMarkKind::ImplementsInterface => hsla(0.56, 0.85, 0.52, 1.0),
                        HierarchyMarkKind::OverridesSuper => hsla(0.36, 0.78, 0.45, 1.0),
                        HierarchyMarkKind::HasImplementations => hsla(0.76, 0.75, 0.58, 1.0),
                        HierarchyMarkKind::HasSubclasses => hsla(0.10, 0.88, 0.52, 1.0),
                    };
                    Some(GutterDecoration::new(start..end).with_color(color))
                })
                .collect()
        });
        self.current_file_hierarchy_marks = marks;
        self.editor_hierarchy_gutters.set(decorations, cx);
    }

    pub(crate) fn all_workspace_roots_for_lsp(&self) -> Vec<PathBuf> {
        let mut roots: Vec<PathBuf> = self
            .writable_workspace_roots()
            .into_iter()
            .map(|(_, p)| p)
            .collect();
        let mut push_unique = |p: PathBuf| {
            if !p.as_os_str().is_empty() && p.is_dir() && !roots.contains(&p) {
                roots.push(p);
            }
        };
        if let Some(proj) = self.active_project() {
            push_unique(proj.root_path.clone());
            for repo in &proj.discovered_repos {
                push_unique(repo.abs_path.clone());
            }
            for ws in self.workspaces_for_project(proj.id) {
                push_unique(ws.effective_dir(&proj).to_path_buf());
            }
        }
        roots
    }

    fn notify_lsp_did_close_paths(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let roots = self.all_workspace_roots_for_lsp();
        for path in paths {
            self.lsp_doc_versions.remove(&path);
            self.lsp_synced_doc_versions.remove(&path);
            self.lsp_did_change_seq.remove(&path);
            self.doc_symbol_cache.remove(&path);
            if let Some(client) = self.lsp.active_client_for_file(&path, &roots) {
                let _ = client.did_close(&path);
            }
        }
    }

    pub fn clear_active_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.nav_request_seq = self.nav_request_seq.wrapping_add(1);
        self.current_file = None;
        self.current_virtual_uri = None;
        self.current_file_kind = OpenFileKind::Text;
        self.current_file_readonly = false;
        self.highlighted_jump_line = None;
        self.jump_chooser = None;
        self.file_outline_open = false;
        self.file_outline_items.clear();
        self.current_file_hierarchy_marks.clear();
        self.editor_hierarchy_gutters.set(Vec::new(), cx);
        self.clear_jump_highlights(cx);
        self.file_find_matches.clear();
        self.file_find_active_idx = 0;
        self.file_find_error = None;
        self.editor_search_ranges.set(Vec::new(), cx);
        self.code_editor.update(cx, |editor, cx| {
            editor.set_readonly(false, cx);
            editor.set_value("", window, cx);
            editor.set_readonly(true, cx);
        });
        cx.notify();
    }

    pub fn activate_open_file_tab(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let virtual_uri = self
            .open_files
            .iter()
            .find(|t| t.virtual_uri.is_none() && t.path == path)
            .or_else(|| self.open_files.iter().find(|t| t.path == path))
            .and_then(|t| t.virtual_uri.clone());
        self.activate_open_tab(path, virtual_uri, window, cx);
    }

    pub fn activate_open_tab(
        &mut self,
        path: PathBuf,
        virtual_uri: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((tab_virtual_uri, readonly, line, col)) = self
            .open_files
            .iter()
            .find(|t| t.path == path && t.virtual_uri == virtual_uri)
            .map(|t| (t.virtual_uri.clone(), t.readonly, t.cursor_line, t.cursor_col))
        else {
            return;
        };
        if self.current_file.as_ref() == Some(&path) && self.current_virtual_uri == tab_virtual_uri
        {
            return;
        }
        if let Some(raw_uri) = tab_virtual_uri
            && let Some(target) = parse_lsp_uri(&raw_uri)
        {
            self.open_virtual_uri_at(target, line, col, true, window, cx);
            self.highlighted_jump_line = None;
            self.clear_jump_highlights(cx);
            return;
        }
        self.open_file_at(&path, line, col, readonly, true, window, cx);
        self.highlighted_jump_line = None;
        self.clear_jump_highlights(cx);
    }

    pub fn close_open_tab(
        &mut self,
        path: PathBuf,
        virtual_uri: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_current_tab_state(cx);
        let Some(idx) = self
            .open_files
            .iter()
            .position(|t| t.path == path && t.virtual_uri == virtual_uri)
        else {
            return;
        };
        let removed = self.open_files.remove(idx);
        let was_active = self.current_file.as_ref() == Some(&removed.path)
            && self.current_virtual_uri == removed.virtual_uri;
        if removed.virtual_uri.is_none()
            && removed.kind == OpenFileKind::Text
            && !self
                .open_files
                .iter()
                .any(|t| t.virtual_uri.is_none() && t.path == removed.path)
        {
            self.notify_lsp_did_close_paths(vec![removed.path]);
        }
        if was_active {
            if self.open_files.is_empty() {
                self.clear_active_editor(window, cx);
            } else {
                let next_idx = idx.min(self.open_files.len() - 1);
                let next_path = self.open_files[next_idx].path.clone();
                let next_vuri = self.open_files[next_idx].virtual_uri.clone();
                self.activate_open_tab(next_path, next_vuri, window, cx);
            }
        }
        cx.notify();
    }

    pub fn close_other_tabs(
        &mut self,
        keep_path: PathBuf,
        keep_virtual_uri: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_current_tab_state(cx);
        let closed_paths: Vec<PathBuf> = self
            .open_files
            .iter()
            .filter(|t| {
                !(t.path == keep_path && t.virtual_uri == keep_virtual_uri)
                    && t.virtual_uri.is_none()
                    && t.kind == OpenFileKind::Text
            })
            .map(|t| t.path.clone())
            .collect();
        self.open_files
            .retain(|t| t.path == keep_path && t.virtual_uri == keep_virtual_uri);
        self.notify_lsp_did_close_paths(closed_paths);
        if self.current_file.as_ref() != Some(&keep_path)
            || self.current_virtual_uri != keep_virtual_uri
        {
            self.activate_open_tab(keep_path, keep_virtual_uri, window, cx);
        }
        cx.notify();
    }

    pub fn close_all_file_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let closed_paths: Vec<PathBuf> = self
            .open_files
            .iter()
            .filter(|t| t.virtual_uri.is_none() && t.kind == OpenFileKind::Text)
            .map(|t| t.path.clone())
            .collect();
        self.open_files.clear();
        self.notify_lsp_did_close_paths(closed_paths);
        self.clear_active_editor(window, cx);
        cx.notify();
    }

    pub fn open_file_at(
        &mut self,
        path: &Path,
        line: u32,
        col: u32,
        readonly: bool,
        push_nav: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same_target = self.current_virtual_uri.is_none()
            && self.current_file.as_deref() == Some(path)
            && (self.current_file_kind != OpenFileKind::Text
                || self.current_file_readonly == readonly);
        if push_nav {
            if self.nav_cursor < self.nav_history.len() {
                self.nav_history.truncate(self.nav_cursor);
            }
            self.nav_history.push(NavEntry {
                path: path.to_path_buf(),
                virtual_uri: None,
                line,
                col,
                readonly,
            });
            self.nav_cursor = self.nav_history.len();
        }

        if !same_target {
            self.nav_request_seq = self.nav_request_seq.wrapping_add(1);
            self.sync_current_tab_state(cx);
            if self.editor_auto_save {
                self.save_all_dirty_files_silent(cx);
            }

            let read_file_payload = |p: &Path| -> std::io::Result<(OpenFileKind, String)> {
                let byte_size = fs::metadata(p)?.len();
                if is_image_preview_file(p) {
                    return Ok((OpenFileKind::Image { byte_size }, String::new()));
                }
                if byte_size > 16 * 1024 * 1024 {
                    return Ok((OpenFileKind::Binary { byte_size }, String::new()));
                }
                let bytes = fs::read(p)?;
                if bytes.iter().take(8192).any(|&b| b == 0) {
                    return Ok((OpenFileKind::Binary { byte_size }, String::new()));
                }
                match String::from_utf8(bytes) {
                    Ok(text) => Ok((OpenFileKind::Text, text)),
                    Err(_) => Ok((OpenFileKind::Binary { byte_size }, String::new())),
                }
            };

            let (kind, content) = if let Some(tab) = self
                .open_files
                .iter_mut()
                .find(|t| t.virtual_uri.is_none() && t.path == path)
            {
                tab.readonly = readonly;
                if tab.kind == OpenFileKind::Text
                    && !readonly
                    && let Some(draft) = tab.draft_content.clone()
                {
                    (OpenFileKind::Text, draft)
                } else {
                    let (disk_kind, disk_text) = match read_file_payload(path) {
                        Ok(v) => v,
                        Err(e) => {
                            self.set_notice(
                                true,
                                format!("读取文件失败 {}: {e}", path.display()),
                                cx,
                            );
                            return;
                        }
                    };
                    tab.kind = disk_kind;
                    tab.disk_content = disk_text.clone();
                    tab.dirty = false;
                    tab.draft_content = None;
                    (disk_kind, disk_text)
                }
            } else {
                let (disk_kind, disk_text) = match read_file_payload(path) {
                    Ok(v) => v,
                    Err(e) => {
                        self.set_notice(true, format!("读取文件失败 {}: {e}", path.display()), cx);
                        return;
                    }
                };
                let doc_mode =
                    if disk_kind == OpenFileKind::Text && doc_preview_kind(path).is_some() {
                        if line > 0 {
                            DocViewMode::Split
                        } else {
                            DocViewMode::Preview
                        }
                    } else {
                        self.doc_view_mode
                    };
                self.open_files.push(OpenFileTab {
                    path: path.to_path_buf(),
                    virtual_uri: None,
                    kind: disk_kind,
                    readonly,
                    disk_content: disk_text.clone(),
                    draft_content: None,
                    dirty: false,
                    cursor_line: line,
                    cursor_col: col,
                    doc_view_mode: doc_mode,
                });
                (disk_kind, disk_text)
            };

            if kind == OpenFileKind::Text
                && doc_preview_kind(path).is_some()
                && let Some(tab) = self
                    .open_files
                    .iter_mut()
                    .find(|t| t.virtual_uri.is_none() && t.path == path)
            {
                if line > 0 && tab.doc_view_mode == DocViewMode::Preview {
                    tab.doc_view_mode = DocViewMode::Split;
                }
                self.doc_view_mode = tab.doc_view_mode;
            }

            let effective_ro = readonly || kind != OpenFileKind::Text;
            let lang = editor_lang_for_path(path);
            self.current_file = Some(path.to_path_buf());
            self.current_virtual_uri = None;
            self.current_file_kind = kind;
            self.current_file_readonly = effective_ro;
            self.current_lang = lang.to_string();
            if kind == OpenFileKind::Text {
                if content.len() <= 2 * 1024 * 1024 {
                    let ver = *self.lsp_doc_versions.entry(path.to_path_buf()).or_insert(1);
                    let roots = self.all_workspace_roots_for_lsp();
                    if let Some(client) = self.lsp.active_client_for_file(path, &roots)
                        && client
                            .did_open(path, detect_lsp_language_id(path), ver, &content)
                            .is_ok()
                    {
                        self.lsp_synced_doc_versions.insert(path.to_path_buf(), ver);
                    }
                }
                self.code_editor.update(cx, |editor, cx| {
                    editor.set_readonly(effective_ro, cx);
                    editor.set_highlighter(lang, cx);
                    editor.set_value(content, window, cx);
                });
                if self.file_find_open {
                    self.refresh_file_find_decorations_only(cx);
                }
                self.refresh_active_file_hierarchy_marks(cx);
                self.reveal_editor_target(line, col, true, window, cx);
                self.schedule_breadcrumbs_refresh(cx);
            } else {
                self.highlighted_jump_line = None;
                self.current_file_hierarchy_marks.clear();
                self.editor_hierarchy_gutters.set(Vec::new(), cx);
                self.clear_jump_highlights(cx);
                self.file_find_matches.clear();
                self.file_find_active_idx = 0;
                self.file_find_error = None;
                self.editor_search_ranges.set(Vec::new(), cx);
                self.code_editor.update(cx, |editor, cx| {
                    editor.set_readonly(false, cx);
                    editor.set_value("", window, cx);
                    editor.set_readonly(true, cx);
                });
                cx.notify();
            }
            return;
        }

        if self.current_file_kind == OpenFileKind::Text {
            if doc_preview_kind(path).is_some()
                && line > 0
                && self.doc_view_mode == DocViewMode::Preview
            {
                self.doc_view_mode = DocViewMode::Split;
            }
            self.reveal_editor_target(line, col, true, window, cx);
            self.schedule_breadcrumbs_refresh(cx);
        } else {
            cx.notify();
        }
    }

    pub fn open_virtual_uri_at(
        &mut self,
        target: LspTargetUri,
        line_0: u32,
        col_0: u32,
        push_nav: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let LspTargetUri::File(path) = target {
            let readonly = self.is_path_readonly_in_active_ws(&path);
            self.open_file_at(&path, line_0, col_0, readonly, push_nav, window, cx);
            return;
        }

        let raw_uri = target.raw_uri();
        let display_name = target.display_name();
        let tab_path = PathBuf::from(&display_name);
        let lang = match &target {
            LspTargetUri::File(_) => unreachable!(),
            LspTargetUri::Jdt { .. } => "java",
            LspTargetUri::Jar { inner_path, .. } => {
                if inner_path.ends_with(".class") || inner_path.ends_with(".java") {
                    "java"
                } else {
                    editor_lang_for_path(&tab_path)
                }
            }
        };

        if push_nav {
            if self.nav_cursor < self.nav_history.len() {
                self.nav_history.truncate(self.nav_cursor);
            }
            self.nav_history.push(NavEntry {
                path: tab_path.clone(),
                virtual_uri: Some(raw_uri.clone()),
                line: line_0,
                col: col_0,
                readonly: true,
            });
            self.nav_cursor = self.nav_history.len();
        }

        if let Some(cached_content) = self
            .open_files
            .iter()
            .find(|t| t.virtual_uri.as_deref() == Some(raw_uri.as_str()))
            .map(|t| t.disk_content.clone())
        {
            if self.current_virtual_uri.as_deref() == Some(raw_uri.as_str()) {
                self.reveal_editor_target(line_0, col_0, true, window, cx);
                return;
            }
            self.apply_loaded_virtual_tab(
                tab_path,
                raw_uri,
                lang,
                cached_content,
                line_0,
                col_0,
                window,
                cx,
            );
            return;
        }

        self.nav_request_seq = self.nav_request_seq.wrapping_add(1);
        let seq = self.nav_request_seq;
        let window_handle = window.window_handle();

        match target {
            LspTargetUri::File(_) => unreachable!(),
            LspTargetUri::Jdt { uri, .. } => {
                let java_client = self.lsp.any_ready_java_client().or_else(|| {
                    let roots = self.all_workspace_roots_for_lsp();
                    self.current_file
                        .as_ref()
                        .filter(|_| self.current_virtual_uri.is_none())
                        .and_then(|cf| self.lsp.active_client_for_file(cf, &roots))
                        .filter(|c| c.key().lang_id == LspLangId::Java)
                        .or_else(|| {
                            self.open_files
                                .iter()
                                .filter(|t| t.virtual_uri.is_none())
                                .find_map(|t| {
                                    self.lsp
                                        .active_client_for_file(&t.path, &roots)
                                        .filter(|c| c.key().lang_id == LspLangId::Java)
                                })
                        })
                });
                let Some(client) = java_client else {
                    self.set_notice(
                        true,
                        "未找到可用的 Java LSP 实例，无法读取 jdt:// 虚拟源码",
                        cx,
                    );
                    return;
                };
                cx.spawn(async move |this, cx| {
                    let res = client.class_file_contents(&uri).await;
                    let _ = window_handle.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |app, cx| {
                            if app.nav_request_seq != seq {
                                return;
                            }
                            match res {
                                Ok(content) => app.apply_loaded_virtual_tab(
                                    tab_path, raw_uri, lang, content, line_0, col_0, window, cx,
                                ),
                                Err(err) => app.set_notice(
                                    true,
                                    format!("读取 jdt:// 虚拟源码失败 ({display_name}): {err:#}"),
                                    cx,
                                ),
                            }
                        });
                    });
                })
                .detach();
            }
            LspTargetUri::Jar {
                jar_path,
                inner_path,
                ..
            } => {
                cx.spawn(async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move { read_jar_entry(&jar_path, &inner_path) })
                        .await;
                    let _ = window_handle.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |app, cx| {
                            if app.nav_request_seq != seq {
                                return;
                            }
                            match res {
                                Ok(content) => app.apply_loaded_virtual_tab(
                                    tab_path, raw_uri, lang, content, line_0, col_0, window, cx,
                                ),
                                Err(err) => app.set_notice(
                                    true,
                                    format!("读取 jar:// 虚拟源码失败 ({display_name}): {err:#}"),
                                    cx,
                                ),
                            }
                        });
                    });
                })
                .detach();
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_loaded_virtual_tab(
        &mut self,
        tab_path: PathBuf,
        raw_uri: String,
        lang: &'static str,
        content: String,
        line_0: u32,
        col_0: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_current_tab_state(cx);
        if self.editor_auto_save {
            self.save_all_dirty_files_silent(cx);
        }
        if let Some(tab) = self
            .open_files
            .iter_mut()
            .find(|t| t.virtual_uri.as_deref() == Some(raw_uri.as_str()))
        {
            tab.cursor_line = line_0;
            tab.cursor_col = col_0;
        } else {
            self.open_files.push(OpenFileTab {
                path: tab_path.clone(),
                virtual_uri: Some(raw_uri.clone()),
                kind: OpenFileKind::Text,
                readonly: true,
                disk_content: content.clone(),
                draft_content: None,
                dirty: false,
                cursor_line: line_0,
                cursor_col: col_0,
                doc_view_mode: self.doc_view_mode,
            });
        }
        self.current_file = Some(tab_path);
        self.current_virtual_uri = Some(raw_uri);
        self.current_file_kind = OpenFileKind::Text;
        self.current_file_readonly = true;
        self.current_lang = lang.to_string();
        self.code_editor.update(cx, |editor, cx| {
            editor.set_readonly(false, cx);
            editor.set_highlighter(lang, cx);
            editor.set_value(content, window, cx);
            editor.set_readonly(true, cx);
        });
        if self.file_find_open {
            self.refresh_file_find_decorations_only(cx);
        }
        self.current_file_hierarchy_marks.clear();
        self.editor_hierarchy_gutters.set(Vec::new(), cx);
        self.reveal_editor_target(line_0, col_0, true, window, cx);
    }

    pub fn terminal_link_search_roots(&self, term_cwd: &Path) -> Vec<PathBuf> {
        let mut roots = vec![term_cwd.to_path_buf()];
        let mut push_unique = |p: PathBuf| {
            if !roots.contains(&p) {
                roots.push(p);
            }
        };
        if let (Some(proj), Some(ws)) = (self.active_project(), self.active_workspace()) {
            push_unique(ws.effective_dir(&proj).to_path_buf());
            if let Some(spec) = ws.worktree_spec() {
                for m in &spec.mounted_repos {
                    push_unique(m.worktree_path.clone());
                }
            }
            push_unique(proj.root_path.clone());
            for repo in &proj.discovered_repos {
                push_unique(repo.abs_path.clone());
            }
        } else if let Some(proj) = self.active_project() {
            push_unique(proj.root_path.clone());
            for repo in &proj.discovered_repos {
                push_unique(repo.abs_path.clone());
            }
        }
        roots
    }

    pub fn open_terminal_file_link(
        &mut self,
        path: PathBuf,
        line: Option<u32>,
        col: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.code_sub_mode = CodeSubMode::Files;
        self.code_terminal_open = true;
        self.switch_main_tab(MainTab::Code, false, cx);
        self.show_global_search = false;
        if let (Some(proj), Some(ws)) = (self.active_project(), self.active_workspace()) {
            let under_ws = path.starts_with(&proj.root_path)
                || path.starts_with(ws.effective_dir(&proj))
                || ws.worktree_spec().is_some_and(|s| {
                    s.mounted_repos
                        .iter()
                        .any(|m| path.starts_with(&m.worktree_path))
                });
            if under_ws {
                self.expand_tree_to_path(&path);
            }
        }
        let readonly = self.is_path_readonly_in_active_ws(&path);
        let ln0 = line.unwrap_or(1).saturating_sub(1);
        let col0 = col.unwrap_or(1).saturating_sub(1);
        self.open_file_at(&path, ln0, col0, readonly, true, window, cx);
        cx.notify();
    }

    pub fn nav_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.nav_cursor <= 1 {
            return;
        }
        self.nav_cursor -= 1;
        if let Some(entry) = self.nav_history.get(self.nav_cursor - 1).cloned() {
            if let Some(raw_uri) = entry.virtual_uri.as_deref()
                && let Some(target) = parse_lsp_uri(raw_uri)
            {
                self.open_virtual_uri_at(target, entry.line, entry.col, false, window, cx);
            } else {
                self.expand_tree_to_path(&entry.path);
                self.open_file_at(
                    &entry.path,
                    entry.line,
                    entry.col,
                    entry.readonly,
                    false,
                    window,
                    cx,
                );
            }
        }
    }

    pub fn nav_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.nav_cursor >= self.nav_history.len() {
            return;
        }
        self.nav_cursor += 1;
        if let Some(entry) = self.nav_history.get(self.nav_cursor - 1).cloned() {
            if let Some(raw_uri) = entry.virtual_uri.as_deref()
                && let Some(target) = parse_lsp_uri(raw_uri)
            {
                self.open_virtual_uri_at(target, entry.line, entry.col, false, window, cx);
            } else {
                self.expand_tree_to_path(&entry.path);
                self.open_file_at(
                    &entry.path,
                    entry.line,
                    entry.col,
                    entry.readonly,
                    false,
                    window,
                    cx,
                );
            }
        }
    }

    pub(crate) fn apply_nav_resolution(
        &mut self,
        action: NavAction,
        res: NavResolution,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match res {
            NavResolution::Jump(cand) => {
                self.jump_chooser = None;
                self.record_live_nav_entry(cx);
                self.jump_to_file_location(
                    &cand.def.file,
                    cand.def.line.saturating_sub(1),
                    cand.def.col.saturating_sub(1),
                    window,
                    cx,
                );
            }
            NavResolution::Choose(candidates) => {
                if let Some(mode) = match action {
                    NavAction::Definition => Some(crate::inline_peek::InlinePeekMode::Definition),
                    NavAction::Implementation => {
                        Some(crate::inline_peek::InlinePeekMode::Implementation)
                    }
                    NavAction::Usages => Some(crate::inline_peek::InlinePeekMode::Usages),
                    _ => None,
                } {
                    let sym = candidates
                        .first()
                        .map(|c| c.def.name.clone())
                        .unwrap_or_else(|| nav_action_title(action).to_string());
                    self.jump_chooser = None;
                    self.open_inline_peek_from_candidates(mode, sym, candidates, cx);
                } else {
                    let origin_file = self.current_file.clone().unwrap_or_default();
                    self.jump_chooser = Some(JumpChooserState {
                        title: nav_action_title(action).to_string(),
                        action,
                        origin_file,
                        candidates,
                        selected_idx: 0,
                    });
                    cx.notify();
                }
            }
            NavResolution::TriggerUsages { symbol, line, col: _ } => {
                self.jump_chooser = None;
                let cf = self.current_file.clone();
                self.show_usages_for_symbol(
                    &symbol,
                    cf.as_deref().map(|p| (p, line as usize)),
                    cx,
                );
            }
            NavResolution::NotFound { reason } => {
                self.set_notice(false, reason, cx);
            }
        }
    }

    pub fn open_file_outline_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.current_file_kind != OpenFileKind::Text {
            self.set_notice(false, "仅支持为当前源码文件打开结构大纲", cx);
            return;
        }
        let Some(path) = self.current_file.clone() else {
            self.set_notice(false, "请先打开一个源码文件", cx);
            return;
        };
        let content = self.code_editor.read(cx).text().to_string();
        let items = extract_file_outline(&path, &content);
        if items.is_empty() {
            self.set_notice(false, "当前文件未解析出类/函数结构符号", cx);
            return;
        }
        let cur_line1 = self.code_editor.read(cx).cursor_position().line + 1;
        let selected = items
            .iter()
            .rposition(|it| it.line <= cur_line1)
            .unwrap_or(0);
        self.jump_chooser = None;
        self.file_outline_items = items;
        self.file_outline_selected = selected;
        self.file_outline_open = true;
        self.file_outline_filter_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.file_outline_filter_input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
        cx.notify();
    }

    pub fn filtered_file_outline_items(&self, cx: &App) -> Vec<FileOutlineItem> {
        let query = self
            .file_outline_filter_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        if query.is_empty() {
            return self.file_outline_items.clone();
        }
        self.file_outline_items
            .iter()
            .filter(|it| {
                it.name.to_lowercase().contains(&query)
                    || it.kind.badge_label().to_lowercase().contains(&query)
                    || it
                        .parent_name
                        .as_deref()
                        .is_some_and(|p| p.to_lowercase().contains(&query))
            })
            .cloned()
            .collect()
    }

    pub fn confirm_file_outline_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.filtered_file_outline_items(cx);
        if items.is_empty() {
            self.file_outline_open = false;
            cx.notify();
            return;
        }
        let idx = self.file_outline_selected.min(items.len() - 1);
        let item = &items[idx];
        let Some(path) = self.current_file.clone() else {
            return;
        };
        self.file_outline_open = false;
        self.record_live_nav_entry(cx);
        self.jump_to_file_location(
            &path,
            item.line.saturating_sub(1),
            item.col.saturating_sub(1),
            window,
            cx,
        );
    }

    pub fn confirm_jump_chooser_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(chooser) = self.jump_chooser.take() else {
            return;
        };
        if chooser.candidates.is_empty() {
            cx.notify();
            return;
        }
        let idx = chooser.selected_idx.min(chooser.candidates.len() - 1);
        let cand = chooser.candidates[idx].clone();
        let virtual_target = cand
            .def
            .file
            .to_str()
            .and_then(parse_lsp_uri)
            .filter(|t| t.is_virtual())
            .or_else(|| {
                cand.def
                    .signature
                    .as_deref()
                    .and_then(parse_lsp_uri)
                    .filter(|t| t.is_virtual())
            });
        if let Some(target) = virtual_target {
            self.record_live_nav_entry(cx);
            self.open_virtual_uri_at(
                target,
                cand.def.line.saturating_sub(1),
                cand.def.col.saturating_sub(1),
                true,
                window,
                cx,
            );
            return;
        }
        self.record_live_nav_entry(cx);
        self.jump_to_file_location(
            &cand.def.file,
            cand.def.line.saturating_sub(1),
            cand.def.col.saturating_sub(1),
            window,
            cx,
        );
    }

    pub fn toggle_active_repo_lsp(&mut self, cx: &mut Context<Self>) {
        if self.current_virtual_uri.is_some() {
            self.set_notice(
                false,
                "当前为三方库虚拟源码，请切换回本地工作区文件后再操作 LSP",
                cx,
            );
            return;
        }
        let Some(file) = self.current_file.clone() else {
            self.set_notice(true, "请先打开一个源码文件再开启对应语言的 LSP", cx);
            return;
        };
        let roots = self.all_workspace_roots_for_lsp();
        let Some(key) = self.lsp.resolve_key_for_file(&file, &roots) else {
            if let Some(lang) = LspLangId::from_path(&file) {
                self.set_notice(
                    false,
                    format!(
                        "{} LSP 已在配置中禁用（当前使用轻索引）",
                        lang.display_name()
                    ),
                    cx,
                );
            } else {
                self.set_notice(
                    false,
                    "当前文件类型暂无可启动的外部 LSP（内置多语言轻索引已提供完整导航）",
                    cx,
                );
            }
            return;
        };

        if self.lsp.active_client_for_file(&file, &roots).is_some() {
            let lsp = self.lsp.clone();
            let lang_name = key.lang_id.display_name();
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .spawn(async move {
                        lsp.stop_key(&key).await;
                    })
                    .await;
                let _ = this.update(cx, |app, cx| {
                    app.set_notice(
                        false,
                        format!("已停止 {lang_name} LSP（已释放语言服务器内存）"),
                        cx,
                    );
                    cx.notify();
                });
            })
            .detach();
            return;
        }

        if self.lsp_attaching {
            return;
        }

        let lsp = self.lsp.clone();
        let key_for_task = key.clone();
        let lang_name = key.lang_id.display_name();
        let idle_mins = (self.multi_lsp_config.global.idle_timeout_secs / 60).max(1);
        self.lsp_attaching = true;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { lsp.ensure_started(key_for_task).await })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.lsp_attaching = false;
                match res {
                    Ok(client) => {
                        let cur_roots = app.all_workspace_roots_for_lsp();
                        if app.current_virtual_uri.is_none()
                            && let Some(cur_path) = app.current_file.clone()
                            && app.current_file_kind == OpenFileKind::Text
                            && app
                                .lsp
                                .resolve_key_for_file(&cur_path, &cur_roots)
                                .as_ref()
                                == Some(&key)
                        {
                            let rope = app.code_editor.read(cx).text();
                            if rope.len() <= 2 * 1024 * 1024 {
                                let text = rope.to_string();
                                let ver =
                                    *app.lsp_doc_versions.entry(cur_path.clone()).or_insert(1);
                                if client
                                    .did_open(
                                        &cur_path,
                                        detect_lsp_language_id(&cur_path),
                                        ver,
                                        &text,
                                    )
                                    .is_ok()
                                {
                                    app.lsp_synced_doc_versions.insert(cur_path.clone(), ver);
                                }
                            }
                        }
                        app.set_notice(
                            false,
                            format!(
                                "已启动 {lang_name} LSP（{}，闲置 {idle_mins} 分钟或切工作区自动释放）",
                                client.server_label()
                            ),
                            cx,
                        );
                    }
                    Err(e) => {
                        let hint = if key.lang_id == LspLangId::Java {
                            " · 可打开「多语言 LSP 设置」一键安装或选择本地 JDK/jdtls"
                        } else {
                            ""
                        };
                        app.set_notice(
                            true,
                            format!("{lang_name} LSP 启动失败，已自动回退轻索引: {e:#}{hint}"),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn send_code_review_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        let Some(file) = self.current_file.clone() else {
            self.set_notice(true, "请先打开源码文件", cx);
            return;
        };
        let comment = self.code_comment_input.read(cx).value().trim().to_string();
        if comment.is_empty() {
            return;
        }
        let (target_label, targets) = self.resolved_review_targets(ws_id);
        if targets.is_empty() {
            self.set_notice(true, "当前工作区无在线终端可接收批注", cx);
            return;
        }

        let (start_line, end_line, snippet) = self.code_editor.update(cx, |ed, _| {
            let sel = ed.selected_range();
            let s_row = ed.text().offset_to_position(sel.start).line as usize + 1;
            let e_row = ed.text().offset_to_position(sel.end).line as usize + 1;
            let txt = if sel.is_empty() {
                String::new()
            } else {
                ed.selected_text().to_string()
            };
            (s_row, e_row.max(s_row), txt)
        });

        let (repo_name, rel_path) = self.workspace_relative_path(&file);
        let msg = format_review_comment(
            &repo_name, &rel_path, start_line, end_line, &snippet, &comment,
        );
        let mut ok_cnt = 0usize;
        let mut last_err = None;
        for agent in &targets {
            match self.hub.dispatch_human_message(ws_id, agent, msg.clone()) {
                Ok(()) => ok_cnt += 1,
                Err(e) => last_err = Some(e),
            }
        }
        if ok_cnt > 0 {
            self.code_comment_input
                .update(cx, |i, cx| i.set_value("", window, cx));
            self.set_notice(
                false,
                format!("已发送批注至 {target_label} (L{start_line}~L{end_line})"),
                cx,
            );
        } else if let Some(e) = last_err {
            self.set_notice(true, format!("发送批注失败: {e:#}"), cx);
        }
    }

    pub fn ensure_diff_commit_input(
        &mut self,
        repo_name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = self.diff_commit_inputs.get(repo_name) {
            return existing.clone();
        }
        let ph = format!("输入 {repo_name} Commit 信息...");
        let entity = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        self.diff_commit_inputs
            .insert(repo_name.to_string(), entity.clone());
        entity
    }

    pub fn refresh_diffs(&mut self, cx: &mut Context<Self>) {
        let (Some(proj), Some(ws)) = (self.active_project(), self.active_workspace()) else {
            return;
        };
        let ws_id = ws.id;
        self.diff_scan_inflight = true;
        self.diff_refresh_seq = self.diff_refresh_seq.wrapping_add(1);
        let seq = self.diff_refresh_seq;
        let need_commits = self.code_sub_mode == CodeSubMode::History
            || self.show_git_log_panel
            || !self.git_commits.is_empty();
        let repo_filter = self.git_log_repo_filter.clone();
        let log_q = self.git_log_search_input.read(cx).value().to_string();
        let need_disk_warm = !self.ws_git_cache.contains_key(&ws_id);
        let cache_file = ws_git_cache_path(&arbiter_home(), ws_id);

        cx.spawn(async move |this, cx| {
            if need_disk_warm
                && let Some((disk_st, disk_df)) = cx
                    .background_executor()
                    .spawn({
                        let cf = cache_file.clone();
                        async move { load_ws_git_cache(&cf) }
                    })
                    .await
            {
                let _ = this.update(cx, |app, cx| {
                    app.ws_git_cache
                        .entry(ws_id)
                        .or_insert_with(|| (disk_st.clone(), disk_df.clone()));
                    if app.active_workspace_id == Some(ws_id) && app.repo_git_statuses.is_empty() {
                        app.repo_git_statuses = disk_st;
                        app.diff_groups = disk_df;
                        if app.show_git_ops_modal && app.git_ops_repo_name.is_none() {
                            if let Some(rn) =
                                app.repo_git_statuses.first().map(|s| s.repo_name.clone())
                            {
                                app.git_ops_repo_name = Some(rn.clone());
                                app.load_git_ops_branches(&rn, cx);
                            }
                        }
                        cx.notify();
                    }
                });
            }

            let fetched = cx
                .background_executor()
                .spawn(async move {
                    let statuses = collect_workspace_git_statuses(&proj, &ws).ok()?;
                    let diffs = diffs_from_statuses(&statuses);
                    save_ws_git_cache(&cache_file, &statuses, &diffs);
                    let commits = if need_commits {
                        Some(collect_workspace_commits(
                            &statuses,
                            repo_filter.as_deref(),
                            &log_q,
                            35,
                        ))
                    } else {
                        None
                    };
                    Some((statuses, diffs, commits))
                })
                .await;

            if let Some((statuses, diffs, commits)) = fetched {
                let _ = this.update(cx, |app, cx| {
                    app.diff_scan_inflight = false;
                    app.ws_git_cache
                        .insert(ws_id, (statuses.clone(), diffs.clone()));
                    if app.active_workspace_id == Some(ws_id) && app.diff_refresh_seq == seq {
                        app.repo_git_statuses = statuses;
                        app.diff_groups = diffs;
                        if let Some(cs) = commits {
                            app.git_commits = cs;
                        }
                        if app.show_git_ops_modal && app.git_ops_repo_name.is_none() {
                            if let Some(rn) =
                                app.repo_git_statuses.first().map(|s| s.repo_name.clone())
                            {
                                app.git_ops_repo_name = Some(rn.clone());
                                app.load_git_ops_branches(&rn, cx);
                            }
                        }
                        if app.current_diff.is_none() && app.diff_groups.is_empty() {
                            if let Some((rn, rp, rel)) =
                                app.repo_git_statuses.iter().find_map(|st| {
                                    st.unpushed_files.first().map(|f| {
                                        (
                                            st.repo_name.clone(),
                                            st.repo_path.clone(),
                                            f.rel_path.clone(),
                                        )
                                    })
                                })
                            {
                                app.open_unpushed_file_diff(rn, rp, rel, cx);
                                return;
                            }
                        }
                        cx.notify();
                    }
                });
            } else {
                let _ = this.update(cx, |app, _| {
                    app.diff_scan_inflight = false;
                });
            }
        })
        .detach();
    }

    pub fn refresh_git_commits_only(&mut self, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        let statuses = self.repo_git_statuses.clone();
        let repo_filter = self.git_log_repo_filter.clone();
        let q = self.git_log_search_input.read(cx).value().to_string();
        cx.spawn(async move |this, cx| {
            let commits = cx
                .background_executor()
                .spawn(async move {
                    collect_workspace_commits(&statuses, repo_filter.as_deref(), &q, 35)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.active_workspace_id == Some(ws_id) {
                    app.git_commits = commits;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn toggle_diff_file_checked(
        &mut self,
        repo_name: String,
        rel_path: String,
        cx: &mut Context<Self>,
    ) {
        let key = (repo_name, rel_path);
        if !self.diff_unchecked_files.remove(&key) {
            self.diff_unchecked_files.insert(key);
        }
        cx.notify();
    }

    pub fn set_all_repo_files_checked(
        &mut self,
        repo_name: String,
        checked: bool,
        cx: &mut Context<Self>,
    ) {
        if checked {
            self.diff_unchecked_files.retain(|(rn, _)| rn != &repo_name);
        } else if let Some(group) = self.diff_groups.iter().find(|g| g.repo_name == repo_name) {
            for f in &group.files {
                self.diff_unchecked_files
                    .insert((repo_name.clone(), f.rel_path.clone()));
            }
        }
        cx.notify();
    }

    pub fn open_diff_file(
        &mut self,
        repo_name: String,
        repo_path: PathBuf,
        rel_path: String,
        cx: &mut Context<Self>,
    ) {
        self.selected_diff_file = Some((repo_name.clone(), repo_path.clone(), rel_path.clone()));
        self.viewing_commit_diff = None;
        self.diff_sel_start = None;
        self.diff_sel_end = None;
        match compute_file_diff(&repo_path, &repo_name, &rel_path) {
            Ok(diff) => {
                self.current_diff = Some(diff);
                cx.notify();
            }
            Err(e) => self.set_notice(true, format!("计算 Diff 失败: {e:#}"), cx),
        }
    }

    pub fn open_commit_file_diff(
        &mut self,
        repo_name: String,
        repo_path: PathBuf,
        commit_hash: String,
        rel_path: String,
        cx: &mut Context<Self>,
    ) {
        self.selected_diff_file = Some((repo_name.clone(), repo_path.clone(), rel_path.clone()));
        let short: String = commit_hash.chars().take(8).collect();
        self.viewing_commit_diff = Some(short);
        self.diff_sel_start = None;
        self.diff_sel_end = None;
        match compute_commit_file_diff(&repo_path, &repo_name, &commit_hash, &rel_path) {
            Ok(diff) => {
                self.current_diff = Some(diff);
                cx.notify();
            }
            Err(e) => self.set_notice(true, format!("计算历史 Commit Diff 失败: {e:#}"), cx),
        }
    }

    pub fn open_unpushed_file_diff(
        &mut self,
        repo_name: String,
        repo_path: PathBuf,
        rel_path: String,
        cx: &mut Context<Self>,
    ) {
        self.selected_diff_file = Some((repo_name.clone(), repo_path.clone(), rel_path.clone()));
        self.viewing_commit_diff = Some("待推送 (↑)".to_string());
        self.diff_sel_start = None;
        self.diff_sel_end = None;
        match compute_unpushed_file_diff(&repo_path, &repo_name, &rel_path) {
            Ok(diff) => {
                self.current_diff = Some(diff);
                cx.notify();
            }
            Err(e) => self.set_notice(true, format!("计算待推送 Diff 失败: {e:#}"), cx),
        }
    }

    pub fn select_git_commit(&mut self, commit: GitCommitEntry, cx: &mut Context<Self>) {
        match list_commit_files(&commit.repo_path, &commit.hash) {
            Ok(files) => {
                if let Some(first) = files.first() {
                    self.selected_diff_file = Some((
                        commit.repo_name.clone(),
                        commit.repo_path.clone(),
                        first.rel_path.clone(),
                    ));
                    let short: String = commit.hash.chars().take(8).collect();
                    self.viewing_commit_diff = Some(short);
                    self.diff_sel_start = None;
                    self.diff_sel_end = None;
                    self.current_diff = compute_commit_file_diff(
                        &commit.repo_path,
                        &commit.repo_name,
                        &commit.hash,
                        &first.rel_path,
                    )
                    .ok();
                } else {
                    self.current_diff = None;
                }
                self.selected_commit_files = files;
                self.selected_git_commit = Some(commit);
                cx.notify();
            }
            Err(e) => self.set_notice(true, format!("读取提交文件失败: {e:#}"), cx),
        }
    }

    fn collect_target_git_repos(
        &self,
        repo_filter: Option<&str>,
    ) -> Option<(RootProject, Vec<RepoGitStatus>)> {
        let (proj, ws) = (self.active_project()?, self.active_workspace()?);
        let statuses = if !self.repo_git_statuses.is_empty() {
            self.repo_git_statuses.clone()
        } else {
            collect_workspace_git_statuses(&proj, &ws).ok()?
        };
        let list: Vec<RepoGitStatus> = statuses
            .into_iter()
            .filter(|s| repo_filter.is_none_or(|f| f == s.repo_name))
            .collect();
        Some((proj, list))
    }

    fn run_git_batch_async<F, C>(
        &mut self,
        label: String,
        task_fn: F,
        on_done: C,
        cx: &mut Context<Self>,
    ) where
        F: FnOnce() -> (bool, usize, String, String) + Send + 'static,
        C: FnOnce(&mut Self, usize) + 'static,
    {
        if self.git_busy_label.is_some() {
            self.set_notice(true, "已有 Git 操作正在执行，请稍候完成", cx);
            return;
        }
        self.git_busy_label = Some(label.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (ok, ok_cnt, summary, detail) = cx
                .background_executor()
                .spawn(async move { task_fn() })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.git_busy_label = None;
                app.git_last_report = Some((ok, summary.clone(), detail));
                if ok_cnt > 0 {
                    on_done(app, ok_cnt);
                }
                app.refresh_diffs(cx);
                app.set_notice(!ok, summary, cx);
            });
        })
        .detach();
    }

    pub fn pull_workspace_repos(&mut self, repo_filter: Option<String>, cx: &mut Context<Self>) {
        let Some((_proj, targets)) = self.collect_target_git_repos(repo_filter.as_deref()) else {
            self.set_notice(true, "当前工作区没有可拉取的 Git 仓库", cx);
            return;
        };
        if targets.is_empty() {
            self.set_notice(true, "当前工作区尚未挂载或包含可操作的 Git 仓库", cx);
            return;
        }
        let label = match repo_filter.as_deref() {
            Some(r) => format!("正在拉取 {r}..."),
            None => format!("正在拉取 {} 个仓库...", targets.len()),
        };
        self.run_git_batch_async(
            label,
            move || {
                let mut ok_cnt = 0usize;
                let mut fail_cnt = 0usize;
                let mut details = Vec::new();
                for r in &targets {
                    let out = pull_repo(&r.repo_path, &r.repo_name);
                    if out.success {
                        ok_cnt += 1;
                    } else {
                        fail_cnt += 1;
                    }
                    details.push(format!(
                        "[{} · {}] {}\n{}",
                        out.repo_name,
                        if out.success { "OK" } else { "FAIL" },
                        out.summary,
                        out.raw_output
                    ));
                }
                let ok = fail_cnt == 0;
                let summary = if ok {
                    format!("拉取完成：{ok_cnt}/{} 个仓库已更新", targets.len())
                } else {
                    format!("拉取完成：成功 {ok_cnt} 个，失败 {fail_cnt} 个（详情见 Git 输出）")
                };
                (ok, ok_cnt, summary, details.join("\n\n"))
            },
            |_, _| {},
            cx,
        );
    }

    pub fn push_workspace_repos(&mut self, repo_filter: Option<String>, cx: &mut Context<Self>) {
        let Some((_proj, targets)) = self.collect_target_git_repos(repo_filter.as_deref()) else {
            self.set_notice(true, "当前工作区没有可推送的 Git 仓库", cx);
            return;
        };
        if targets.is_empty() {
            self.set_notice(true, "当前工作区暂无可推送的 Git 仓库", cx);
            return;
        }
        let target_ws_id = self.active_workspace_id;
        let label = match repo_filter.as_deref() {
            Some(r) => format!("正在推送 {r}..."),
            None => format!("正在推送 {} 个仓库...", targets.len()),
        };
        self.run_git_batch_async(
            label,
            move || {
                let mut ok_cnt = 0usize;
                let mut fail_cnt = 0usize;
                let mut details = Vec::new();
                for r in &targets {
                    let out = push_repo(&r.repo_path, &r.repo_name);
                    if out.success {
                        ok_cnt += 1;
                    } else {
                        fail_cnt += 1;
                    }
                    details.push(format!(
                        "[{} · {}] {}\n{}",
                        out.repo_name,
                        if out.success { "OK" } else { "FAIL" },
                        out.summary,
                        out.raw_output
                    ));
                }
                let ok = fail_cnt == 0;
                let summary = if ok {
                    format!("推送完成：{ok_cnt}/{} 个仓库已推送至远端", targets.len())
                } else {
                    format!("推送结果：成功 {ok_cnt} 个，失败 {fail_cnt} 个")
                };
                (ok, ok_cnt, summary, details.join("\n\n"))
            },
            move |app, ok_cnt| {
                let Some(ws_id) = target_ws_id else {
                    return;
                };
                if app.active_workspace_id != Some(ws_id) {
                    return;
                }
                let target_label = repo_filter
                    .as_deref()
                    .map(|r| format!("[{r}] "))
                    .unwrap_or_default();
                if app.show_archive_modal {
                    app.archive_irreversible_executed = true;
                    app.archive_modal_confirm_step = ArchiveConfirmStep::ArchivedPushed;
                    let _ = app.hub.flow_record_stage_event(
                        ws_id,
                        StageFlowEvent {
                            timestamp: 0,
                            stage: "archive".to_string(),
                            from_step: 3,
                            to_step: 4,
                            kind: StageFlowKind::StageDeliver,
                            actor: "user".to_string(),
                            note: format!("{target_label}推送 {ok_cnt} 个归档仓库至远端"),
                        },
                    );
                } else if app.show_deliver_modal {
                    let stage = match app.deliver_modal_scope {
                        DeliverScope::Requirement => "requirement",
                        DeliverScope::Design => "design",
                        DeliverScope::Tasks | DeliverScope::All => "tasks",
                    };
                    let _ = app.hub.flow_record_stage_event(
                        ws_id,
                        StageFlowEvent {
                            timestamp: 0,
                            stage: stage.to_string(),
                            from_step: 3,
                            to_step: 4,
                            kind: StageFlowKind::StageDeliver,
                            actor: "user".to_string(),
                            note: format!("{target_label}推送 {ok_cnt} 个仓库至远端"),
                        },
                    );
                }
            },
            cx,
        );
    }

    pub fn abort_repo_merge(
        &mut self,
        repo_name: String,
        repo_path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        match abort_merge(&repo_path) {
            Ok(msg) => {
                self.refresh_diffs(cx);
                self.set_notice(false, format!("[{repo_name}] {msg}"), cx);
            }
            Err(e) => self.set_notice(true, format!("[{repo_name}] 中止合并失败: {e:#}"), cx),
        }
    }

    pub fn stash_workspace_or_repo(
        &mut self,
        repo_filter: Option<String>,
        pop: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_proj, targets)) = self.collect_target_git_repos(repo_filter.as_deref()) else {
            return;
        };
        if targets.is_empty() {
            return;
        }
        let batch_all = repo_filter.is_none();
        let msg = self.git_stash_msg_input.read(cx).value().trim().to_string();
        let msg_opt = (!msg.is_empty()).then_some(msg);
        let mut ok_cnt = 0usize;
        let mut skipped = 0usize;
        let mut errs = Vec::new();
        for r in &targets {
            if batch_all {
                if pop && !has_stash_entries(&r.repo_path) {
                    skipped += 1;
                    continue;
                }
                if !pop && !has_uncommitted_changes(&r.repo_path) {
                    skipped += 1;
                    continue;
                }
            } else {
                if pop && !has_stash_entries(&r.repo_path) {
                    self.set_notice(false, format!("{}: 暂无可弹出的暂存记录", r.repo_name), cx);
                    return;
                }
                if !pop && !has_uncommitted_changes(&r.repo_path) {
                    self.set_notice(false, format!("{}: 暂无未提交修改", r.repo_name), cx);
                    return;
                }
            }
            let res = if pop {
                stash_pop(&r.repo_path)
            } else {
                stash_push(&r.repo_path, msg_opt.as_deref())
            };
            match res {
                Ok(_) => ok_cnt += 1,
                Err(e) => errs.push(format!("{}: {e:#}", r.repo_name)),
            }
        }
        if !pop && errs.is_empty() {
            self.git_stash_msg_input
                .update(cx, |i, cx| i.set_value("", window, cx));
        }
        self.refresh_diffs(cx);
        if !errs.is_empty() {
            self.set_notice(true, errs.join("\n"), cx);
        } else if ok_cnt == 0 && skipped > 0 {
            let empty_tip = if pop {
                "各仓库暂无可弹出的暂存记录"
            } else {
                "各仓库暂无未提交修改"
            };
            self.set_notice(false, empty_tip, cx);
        } else {
            let act = if pop { "恢复暂存" } else { "暂存修改" };
            self.set_notice(false, format!("{act} 完成（处理 {ok_cnt} 个仓库）"), cx);
        }
    }

    pub fn cherry_pick_action(
        &mut self,
        repo_name: String,
        repo_path: PathBuf,
        commit_hash: String,
        cx: &mut Context<Self>,
    ) {
        match cherry_pick_commit(&repo_path, &commit_hash) {
            Ok(msg) => {
                self.refresh_diffs(cx);
                self.set_notice(false, format!("[{repo_name}] {msg}"), cx);
            }
            Err(e) => self.set_notice(true, format!("[{repo_name}] Cherry-Pick 失败: {e:#}"), cx),
        }
    }

    pub fn revert_commit_action(
        &mut self,
        repo_name: String,
        repo_path: PathBuf,
        commit_hash: String,
        cx: &mut Context<Self>,
    ) {
        match revert_commit(&repo_path, &commit_hash) {
            Ok(msg) => {
                self.refresh_diffs(cx);
                self.set_notice(false, format!("[{repo_name}] {msg}"), cx);
            }
            Err(e) => self.set_notice(true, format!("[{repo_name}] Revert 失败: {e:#}"), cx),
        }
    }

    pub fn undo_last_commit_action(
        &mut self,
        repo_name: String,
        repo_path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        match soft_reset_head_one(&repo_path) {
            Ok(msg) => {
                self.refresh_diffs(cx);
                self.set_notice(false, format!("[{repo_name}] {msg}"), cx);
            }
            Err(e) => self.set_notice(true, format!("[{repo_name}] Soft Reset 失败: {e:#}"), cx),
        }
    }

    fn resolve_active_git_repo_target(&self, repo_name: &str) -> Option<WorkspaceRepoTarget> {
        let proj = self.active_project()?;
        let ws = self.active_workspace()?;
        resolve_workspace_repo_targets(&proj, &ws)
            .into_iter()
            .find(|t| t.repo_name == repo_name)
    }

    fn apply_unified_remote_to_plan(
        catalog: &RepoBranchCatalog,
        remote_branch: &str,
        plan: &mut RepoMergePlan,
    ) {
        let matched = catalog.remote_branches.iter().find_map(|group| {
            let prefix = format!("{}/", group.remote);
            let bare = remote_branch.strip_prefix(&prefix)?;
            let exists = group
                .branches
                .iter()
                .any(|b| b == remote_branch || b == bare);
            exists.then(|| (group.remote.clone(), bare.to_string()))
        });
        if let Some((remote, branch)) = matched {
            plan.enabled = true;
            plan.remote = Some(remote);
            plan.branch = Some(branch);
        } else {
            plan.enabled = false;
            plan.remote = None;
            plan.branch = None;
        }
    }

    fn dirty_warning_text() -> String {
        "当前工作区存在未提交改动：「拉入当前分支」前需先 Stash 暂存；「合入目标分支」在隔离 Worktree 执行不受影响。"
            .to_string()
    }

    fn sync_active_repo_selection_into_plan(&mut self) {
        let Some(cur_repo) = self.git_ops_repo_name.clone() else {
            return;
        };
        let plan = self.git_ops_repo_plans.entry(cur_repo).or_default();
        if self.git_ops_selected_remote.is_some() || plan.remote.is_none() {
            plan.remote = self.git_ops_selected_remote.clone();
        }
        if self.git_ops_selected_branch.is_some() || plan.branch.is_none() {
            plan.branch = self.git_ops_selected_branch.clone();
        }
    }

    fn default_remote_for_catalog(catalog: &RepoBranchCatalog) -> Option<String> {
        catalog
            .remotes
            .iter()
            .find(|r| r.as_str() == "origin")
            .or_else(|| catalog.remotes.first())
            .cloned()
    }

    fn fetch_git_ops_repo_catalog(&mut self, target: WorkspaceRepoTarget, cx: &mut Context<Self>) {
        let repo_name_owned = target.repo_name.clone();
        let repo_dir = target.repo_path.clone();
        let base_branch = target.base_branch.clone();
        self.git_ops_loading_repos.insert(repo_name_owned.clone());
        if self.git_ops_repo_name.as_deref() == Some(repo_name_owned.as_str()) {
            self.git_ops_loading_branches = true;
            self.git_ops_error = None;
        }

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let catalog = list_repo_branches_all(&repo_dir)?;
                    let dirty = is_working_tree_dirty(&repo_dir).unwrap_or(false);
                    anyhow::Ok((catalog, dirty))
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.git_ops_loading_repos.remove(&repo_name_owned);
                let is_active =
                    app.git_ops_repo_name.as_deref() == Some(repo_name_owned.as_str());
                if is_active {
                    app.git_ops_loading_branches = false;
                }
                match res {
                    Ok((catalog, dirty)) => {
                        app.git_ops_dirty_repos
                            .insert(repo_name_owned.clone(), dirty);
                        let default_remote = Self::default_remote_for_catalog(&catalog);
                        let direction = app.git_ops_direction;
                        let unified_rb = (app.git_ops_batch_mode == GitOpsBatchMode::UnifiedRemote)
                            .then(|| app.git_ops_unified_remote_branch.clone())
                            .flatten();
                        let active_remote = is_active
                            .then(|| app.git_ops_selected_remote.clone())
                            .flatten();
                        let active_branch = is_active
                            .then(|| app.git_ops_selected_branch.clone())
                            .flatten();

                        let plan = app
                            .git_ops_repo_plans
                            .entry(repo_name_owned.clone())
                            .or_default();
                        if let Some(r) = active_remote {
                            plan.remote = Some(r);
                        }
                        if let Some(b) = active_branch {
                            plan.branch = Some(b);
                        }
                        if let Some(rb) = unified_rb.as_deref() {
                            Self::apply_unified_remote_to_plan(&catalog, rb, plan);
                        } else {
                            if plan.remote.is_none() && direction == MergeDirection::PushToTarget {
                                plan.remote = default_remote;
                            }
                            if plan.branch.is_none()
                                && !base_branch.is_empty()
                                && catalog.local_branches.iter().any(|b| b == &base_branch)
                            {
                                plan.branch = Some(base_branch);
                            }
                        }
                        let plan_cloned = plan.clone();
                        app.git_ops_catalogs
                            .insert(repo_name_owned.clone(), catalog.clone());
                        if is_active {
                            app.git_ops_selected_remote = plan_cloned.remote;
                            app.git_ops_selected_branch = plan_cloned.branch;
                            app.git_ops_branch_catalog = Some(catalog);
                            app.git_ops_dirty_warning =
                                dirty.then(Self::dirty_warning_text);
                        }
                    }
                    Err(e) => {
                        if is_active {
                            app.git_ops_error = Some(format!("拉取分支目录失败: {e:#}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 打开双向分支合并弹窗，默认定位指定仓并并发拉取工作区全部仓库分支目录与脏态
    pub fn open_git_ops_modal(&mut self, repo_name: Option<String>, cx: &mut Context<Self>) {
        self.refresh_diffs(cx);
        let targets = self
            .active_project()
            .zip(self.active_workspace())
            .map(|(proj, ws)| resolve_workspace_repo_targets(&proj, &ws))
            .unwrap_or_default();
        let fallback_repo = self
            .repo_git_statuses
            .first()
            .map(|r| r.repo_name.clone())
            .or_else(|| targets.first().map(|t| t.repo_name.clone()));
        let target_repo = repo_name.or(fallback_repo);
        self.close_all_modals();
        self.show_git_ops_modal = true;
        self.git_ops_repo_name = target_repo.clone();
        self.git_ops_dirty_prompt = false;
        self.git_ops_dirty_warning = None;
        self.git_ops_error = None;
        self.git_ops_pending_delete = None;
        self.batch_merge_summary = None;
        if self.merge_resolver.is_none() {
            self.batch_merge_queue = None;
        }

        let valid_names: HashSet<String> = targets.iter().map(|t| t.repo_name.clone()).collect();
        self.git_ops_repo_plans.retain(|k, _| valid_names.contains(k));
        for t in &targets {
            self.git_ops_repo_plans
                .entry(t.repo_name.clone())
                .or_default();
        }

        if let Some(rn) = target_repo.as_deref() {
            let plan = self.git_ops_repo_plans.get(rn).cloned().unwrap_or_default();
            self.git_ops_selected_remote = plan.remote;
            self.git_ops_selected_branch = plan.branch;
            self.git_ops_branch_catalog = self.git_ops_catalogs.get(rn).cloned();
        } else {
            self.git_ops_branch_catalog = None;
            self.git_ops_selected_remote = None;
            self.git_ops_selected_branch = None;
        }

        self.git_ops_loading_branches = false;
        for target in targets {
            self.fetch_git_ops_repo_catalog(target, cx);
        }
        cx.notify();
    }

    /// 切换分支合并弹窗中的目标仓库，保留前仓已选目标并优先从多仓缓存恢复视图
    pub fn select_git_ops_repo(&mut self, repo_name: String, cx: &mut Context<Self>) {
        if self.git_ops_repo_name.as_deref() != Some(repo_name.as_str()) {
            self.sync_active_repo_selection_into_plan();
        }
        self.git_ops_repo_name = Some(repo_name.clone());
        let plan = self
            .git_ops_repo_plans
            .get(&repo_name)
            .cloned()
            .unwrap_or_default();
        self.git_ops_selected_remote = plan.remote;
        self.git_ops_selected_branch = plan.branch;
        self.git_ops_branch_catalog = self.git_ops_catalogs.get(&repo_name).cloned();
        self.git_ops_dirty_prompt = false;
        self.git_ops_dirty_warning = self
            .git_ops_dirty_repos
            .get(&repo_name)
            .copied()
            .unwrap_or(false)
            .then(Self::dirty_warning_text);
        self.git_ops_error = None;
        self.git_ops_pending_delete = None;
        self.git_ops_loading_branches = self.git_ops_loading_repos.contains(&repo_name);
        if !self.git_ops_catalogs.contains_key(&repo_name)
            && !self.git_ops_loading_repos.contains(&repo_name)
        {
            self.load_git_ops_branches(&repo_name, cx);
        } else {
            cx.notify();
        }
    }

    /// 切换双向合并方向（拉入当前 / 合入目标）
    pub fn set_git_ops_direction(&mut self, dir: MergeDirection, cx: &mut Context<Self>) {
        self.git_ops_direction = dir;
        self.git_ops_dirty_prompt = false;
        self.git_ops_dirty_warning = None;
        self.git_ops_error = None;
        if dir == MergeDirection::PushToTarget {
            for (rn, cat) in &self.git_ops_catalogs {
                let plan = self.git_ops_repo_plans.entry(rn.clone()).or_default();
                if plan.remote.is_none() {
                    plan.remote = Self::default_remote_for_catalog(cat);
                }
            }
            if self.git_ops_selected_remote.is_none()
                && let Some(cat) = &self.git_ops_branch_catalog
            {
                self.git_ops_selected_remote = Self::default_remote_for_catalog(cat);
            }
        } else {
            for (rn, plan) in &mut self.git_ops_repo_plans {
                if let (Some(remote), Some(branch)) =
                    (plan.remote.as_deref(), plan.branch.as_deref())
                    && let Some(cat) = self.git_ops_catalogs.get(rn)
                {
                    let prefixed = format!("{remote}/{branch}");
                    let exists_in_remote = cat.remote_branches.iter().any(|grp| {
                        grp.remote == remote
                            && grp.branches.iter().any(|b| b == branch || b == &prefixed)
                    });
                    if !exists_in_remote && cat.local_branches.iter().any(|lb| lb == branch) {
                        plan.remote = None;
                    }
                }
            }
            if let Some(rn) = &self.git_ops_repo_name
                && let Some(plan) = self.git_ops_repo_plans.get(rn)
            {
                self.git_ops_selected_remote = plan.remote.clone();
            }
        }
        cx.notify();
    }

    /// 后台异步拉取指定仓库的全量本地/远端分支列表与工作树脏态检查
    pub fn load_git_ops_branches(&mut self, repo_name: &str, cx: &mut Context<Self>) {
        let Some(target) = self.resolve_active_git_repo_target(repo_name) else {
            self.git_ops_loading_branches = false;
            self.git_ops_error = Some(format!("当前工作区未找到仓库 {repo_name}"));
            cx.notify();
            return;
        };
        self.fetch_git_ops_repo_catalog(target, cx);
        cx.notify();
    }

    pub fn set_git_ops_batch_mode(&mut self, mode: GitOpsBatchMode, cx: &mut Context<Self>) {
        self.sync_active_repo_selection_into_plan();
        self.git_ops_batch_mode = mode;
        self.git_ops_dirty_prompt = false;
        self.git_ops_error = None;
        self.git_ops_pending_delete = None;
        if mode == GitOpsBatchMode::UnifiedRemote
            && let Some(rb) = self.git_ops_unified_remote_branch.clone()
        {
            self.select_git_ops_unified_remote_branch(rb, cx);
            return;
        }
        cx.notify();
    }

    pub fn set_git_ops_repo_selection(
        &mut self,
        repo_name: String,
        remote: Option<String>,
        branch: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let has_valid_branch = branch.as_deref().is_some_and(|b| !b.trim().is_empty());
        let plan = self.git_ops_repo_plans.entry(repo_name.clone()).or_default();
        plan.remote = remote.clone();
        plan.branch = branch.clone();
        if has_valid_branch {
            plan.enabled = true;
        }
        if self.git_ops_repo_name.as_deref() == Some(repo_name.as_str()) {
            self.git_ops_selected_remote = remote;
            self.git_ops_selected_branch = branch;
        }
        self.git_ops_dirty_prompt = false;
        self.git_ops_error = None;
        cx.notify();
    }

    pub fn toggle_git_ops_repo_enabled(&mut self, repo_name: String, cx: &mut Context<Self>) {
        let plan = self.git_ops_repo_plans.entry(repo_name).or_default();
        plan.enabled = !plan.enabled;
        self.git_ops_dirty_prompt = false;
        self.git_ops_error = None;
        cx.notify();
    }

    /// 请求在分支管理弹窗内确认删除指定本地或远端分支
    pub fn request_delete_git_branch(
        &mut self,
        target: PendingDeleteBranchTarget,
        cx: &mut Context<Self>,
    ) {
        self.git_ops_pending_delete = Some(PendingDeleteBranch {
            target,
            needs_force: false,
            last_error: None,
        });
        self.git_ops_error = None;
        cx.notify();
    }

    /// 取消分支删除确认
    pub fn cancel_delete_git_branch(&mut self, cx: &mut Context<Self>) {
        self.git_ops_pending_delete = None;
        cx.notify();
    }

    /// 确认执行本地/远端/全仓联动远端分支删除
    pub fn confirm_delete_git_branch(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.git_ops_deleting_branch || self.busy_merge_ops {
            return;
        }
        let Some(pending) = self.git_ops_pending_delete.clone() else {
            return;
        };
        let target = pending.target.clone();
        self.git_ops_deleting_branch = true;
        self.git_ops_error = None;
        cx.notify();

        match target {
            PendingDeleteBranchTarget::Local { repo_name, branch } => {
                let Some(repo_target) = self.resolve_active_git_repo_target(&repo_name) else {
                    self.git_ops_deleting_branch = false;
                    self.git_ops_pending_delete = None;
                    self.git_ops_error = Some(format!("当前工作区未找到仓库 {repo_name}"));
                    cx.notify();
                    return;
                };
                let repo_path = repo_target.repo_path;
                let branch_bg = branch.clone();
                cx.spawn(async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move { delete_local_branch(&repo_path, &branch_bg, force) })
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        app.git_ops_deleting_branch = false;
                        match res {
                            Ok(msg) => {
                                app.git_ops_pending_delete = None;
                                if let Some(plan) = app.git_ops_repo_plans.get_mut(&repo_name)
                                    && plan.remote.is_none()
                                    && plan.branch.as_deref() == Some(branch.as_str())
                                {
                                    plan.branch = None;
                                    plan.enabled = false;
                                }
                                if app.git_ops_repo_name.as_deref() == Some(repo_name.as_str())
                                    && app.git_ops_selected_remote.is_none()
                                    && app.git_ops_selected_branch.as_deref()
                                        == Some(branch.as_str())
                                {
                                    app.git_ops_selected_branch = None;
                                }
                                app.load_git_ops_branches(&repo_name, cx);
                                app.refresh_diffs(cx);
                                app.set_notice(false, format!("[{repo_name}] {msg}"), cx);
                            }
                            Err(e) => {
                                let err_str = format!("{e:#}");
                                if !force && is_unmerged_branch_error(&err_str) {
                                    app.git_ops_pending_delete = Some(PendingDeleteBranch {
                                        target: PendingDeleteBranchTarget::Local {
                                            repo_name: repo_name.clone(),
                                            branch: branch.clone(),
                                        },
                                        needs_force: true,
                                        last_error: Some(err_str),
                                    });
                                } else {
                                    app.git_ops_pending_delete = None;
                                    app.git_ops_error = Some(err_str);
                                }
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            PendingDeleteBranchTarget::Remote {
                repo_name,
                remote,
                branch,
            } => {
                let Some(repo_target) = self.resolve_active_git_repo_target(&repo_name) else {
                    self.git_ops_deleting_branch = false;
                    self.git_ops_pending_delete = None;
                    self.git_ops_error = Some(format!("当前工作区未找到仓库 {repo_name}"));
                    cx.notify();
                    return;
                };
                let repo_path = repo_target.repo_path;
                let remote_bg = remote.clone();
                let branch_bg = branch.clone();
                cx.spawn(async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move {
                            delete_remote_branch(&repo_path, &remote_bg, &branch_bg)
                        })
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        app.git_ops_deleting_branch = false;
                        app.git_ops_pending_delete = None;
                        match res {
                            Ok(msg) => {
                                if let Some(plan) = app.git_ops_repo_plans.get_mut(&repo_name)
                                    && plan.remote.as_deref() == Some(remote.as_str())
                                    && plan.branch.as_deref() == Some(branch.as_str())
                                {
                                    plan.branch = None;
                                    plan.enabled = false;
                                }
                                if app.git_ops_repo_name.as_deref() == Some(repo_name.as_str())
                                    && app.git_ops_selected_remote.as_deref()
                                        == Some(remote.as_str())
                                    && app.git_ops_selected_branch.as_deref()
                                        == Some(branch.as_str())
                                {
                                    app.git_ops_selected_branch = None;
                                }
                                app.load_git_ops_branches(&repo_name, cx);
                                app.set_notice(false, format!("[{repo_name}] {msg}"), cx);
                            }
                            Err(e) => {
                                app.git_ops_error = Some(format!("{e:#}"));
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            PendingDeleteBranchTarget::UnifiedRemote {
                repos,
                remote,
                branch,
            } => {
                let mut pairs = Vec::new();
                for rn in &repos {
                    if let Some(rt) = self.resolve_active_git_repo_target(rn) {
                        pairs.push((rn.clone(), rt.repo_path));
                    }
                }
                if pairs.is_empty() {
                    self.git_ops_deleting_branch = false;
                    self.git_ops_pending_delete = None;
                    self.git_ops_error = Some("未找到可执行删除的目标仓库".to_string());
                    cx.notify();
                    return;
                }
                let remote_bg = remote.clone();
                let branch_bg = branch.clone();
                cx.spawn(async move |this, cx| {
                    let outcomes = cx
                        .background_executor()
                        .spawn(async move {
                            let mut out = Vec::with_capacity(pairs.len());
                            for (rn, rpath) in pairs {
                                let res = delete_remote_branch(&rpath, &remote_bg, &branch_bg)
                                    .map_err(|e| format!("{e:#}"));
                                out.push((rn, res));
                            }
                            out
                        })
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        app.git_ops_deleting_branch = false;
                        app.git_ops_pending_delete = None;
                        let full_rb = format!("{remote}/{branch}");
                        let mut ok_repos = Vec::new();
                        let mut errs = Vec::new();
                        for (rn, res) in &outcomes {
                            match res {
                                Ok(_) => {
                                    ok_repos.push(rn.clone());
                                    if app.git_ops_unified_remote_branch.as_deref()
                                        == Some(full_rb.as_str())
                                        && let Some(plan) = app.git_ops_repo_plans.get_mut(rn)
                                    {
                                        plan.branch = None;
                                        plan.enabled = false;
                                    }
                                }
                                Err(err) => {
                                    errs.push(format!("[{rn}] {err}"));
                                }
                            }
                            app.load_git_ops_branches(rn, cx);
                        }
                        if errs.is_empty()
                            && app.git_ops_unified_remote_branch.as_deref()
                                == Some(full_rb.as_str())
                        {
                            app.git_ops_unified_remote_branch = None;
                        }
                        if errs.is_empty() {
                            app.set_notice(
                                false,
                                format!("已删除 {full_rb}（共 {} 仓）", ok_repos.len()),
                                cx,
                            );
                        } else {
                            let err_detail = errs.join("\n");
                            app.git_ops_error = Some(err_detail);
                            app.set_notice(
                                true,
                                format!(
                                    "删除 {full_rb} 完成：成功 {} 仓，失败 {} 仓",
                                    ok_repos.len(),
                                    errs.len()
                                ),
                                cx,
                            );
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    /// 模式 A：选定统一远端分支后遍历全仓分支目录联动填充（缺分支仓自动跳过）
    pub fn select_git_ops_unified_remote_branch(
        &mut self,
        remote_branch: String,
        cx: &mut Context<Self>,
    ) {
        self.git_ops_unified_remote_branch = Some(remote_branch.clone());
        let targets = self
            .active_project()
            .zip(self.active_workspace())
            .map(|(proj, ws)| resolve_workspace_repo_targets(&proj, &ws))
            .unwrap_or_default();
        for target in &targets {
            let plan = self
                .git_ops_repo_plans
                .entry(target.repo_name.clone())
                .or_default();
            if let Some(catalog) = self.git_ops_catalogs.get(&target.repo_name) {
                Self::apply_unified_remote_to_plan(catalog, &remote_branch, plan);
            } else {
                plan.enabled = false;
                plan.remote = None;
                plan.branch = None;
            }
        }
        if let Some(cur_repo) = self.git_ops_repo_name.as_deref()
            && let Some(plan) = self.git_ops_repo_plans.get(cur_repo)
        {
            self.git_ops_selected_remote = plan.remote.clone();
            self.git_ops_selected_branch = plan.branch.clone();
        }
        self.git_ops_dirty_prompt = false;
        self.git_ops_error = None;
        cx.notify();
    }

    /// 返回当前待执行合并且工作树脏的仓库列表（仅 PullIntoCurrent 时需要 Stash）
    pub fn batch_merge_dirty_repos(&self) -> Vec<String> {
        if self.git_ops_direction != MergeDirection::PullIntoCurrent {
            return Vec::new();
        }
        let Some((proj, ws)) = self.active_project().zip(self.active_workspace()) else {
            return Vec::new();
        };
        resolve_workspace_repo_targets(&proj, &ws)
            .into_iter()
            .filter(|t| {
                self.git_ops_repo_plans.get(&t.repo_name).is_some_and(|p| {
                    p.enabled && p.branch.as_deref().is_some_and(|b| !b.trim().is_empty())
                }) && self
                    .git_ops_dirty_repos
                    .get(&t.repo_name)
                    .copied()
                    .unwrap_or(false)
            })
            .map(|t| t.repo_name)
            .collect()
    }

    /// 发起多仓批量分支合并（支持模式 A 统一远端分支与模式 B 逐仓勾选配置，串行队列执行）
    pub fn start_batch_merge_action(&mut self, cx: &mut Context<Self>) {
        if self.busy_merge_ops {
            return;
        }
        if self.batch_merge_queue.is_some() || self.merge_resolver.is_some() {
            self.git_ops_error = Some("当前仍有冲突解决或批量合并队列正在进行中".to_string());
            cx.notify();
            return;
        }
        self.sync_active_repo_selection_into_plan();
        let Some((proj, ws)) = self.active_project().zip(self.active_workspace()) else {
            self.git_ops_error = Some("请先选择工作区".to_string());
            cx.notify();
            return;
        };
        let targets = resolve_workspace_repo_targets(&proj, &ws);
        if targets.is_empty() {
            self.git_ops_error = Some("当前工作区暂无可合并仓库".to_string());
            cx.notify();
            return;
        }
        if self.git_ops_batch_mode == GitOpsBatchMode::UnifiedRemote
            && self
                .git_ops_unified_remote_branch
                .as_deref()
                .is_none_or(|b| b.trim().is_empty())
        {
            self.git_ops_error = Some("请先选择要联动合并的统一远端分支".to_string());
            cx.notify();
            return;
        }

        let direction = self.git_ops_direction;
        let mut pending = VecDeque::new();
        let mut skipped_results = Vec::new();
        for target in &targets {
            let plan = self.git_ops_repo_plans.get(&target.repo_name);
            let branch_opt = plan
                .filter(|p| p.enabled)
                .and_then(|p| p.branch.as_ref())
                .map(|b| b.trim().to_string())
                .filter(|b| !b.is_empty());
            match branch_opt {
                Some(branch) => {
                    let mut remote = plan.and_then(|p| p.remote.clone());
                    if direction == MergeDirection::PushToTarget
                        && remote.as_deref().is_none_or(|r| r.trim().is_empty())
                    {
                        remote = self
                            .git_ops_catalogs
                            .get(&target.repo_name)
                            .and_then(Self::default_remote_for_catalog)
                            .or_else(|| Some("origin".to_string()));
                    }
                    pending.push_back(BatchMergeQueueItem {
                        repo_name: target.repo_name.clone(),
                        direction,
                        remote,
                        branch,
                    });
                }
                None => {
                    if self.git_ops_batch_mode == GitOpsBatchMode::UnifiedRemote {
                        skipped_results.push((
                            target.repo_name.clone(),
                            BatchMergeOutcomeStatus::Skipped("无此分支（自动跳过）".to_string()),
                        ));
                    }
                }
            }
        }

        if pending.is_empty() {
            self.git_ops_error = Some(match self.git_ops_batch_mode {
                GitOpsBatchMode::UnifiedRemote => "所有仓库均缺失所选远端分支，无可合并仓库".to_string(),
                GitOpsBatchMode::PerRepo => "请至少勾选 1 个已选定目标分支的仓库".to_string(),
            });
            cx.notify();
            return;
        }

        if direction == MergeDirection::PullIntoCurrent {
            for item in &pending {
                if let Some(target) = targets.iter().find(|t| t.repo_name == item.repo_name) {
                    let dirty = is_working_tree_dirty(&target.repo_path).unwrap_or(false);
                    self.git_ops_dirty_repos
                        .insert(target.repo_name.clone(), dirty);
                }
            }
            let dirty_repos = self.batch_merge_dirty_repos();
            if !dirty_repos.is_empty() {
                self.git_ops_dirty_prompt = true;
                self.git_ops_dirty_warning = Some(format!(
                    "以下仓库工作树存在未提交改动，拉入当前分支前需先 Stash 暂存：{}",
                    dirty_repos.join("、")
                ));
                cx.notify();
                return;
            }
        }

        let total = pending.len();
        self.batch_merge_summary = None;
        self.git_ops_dirty_prompt = false;
        self.git_ops_dirty_warning = None;
        self.git_ops_error = None;
        self.show_git_ops_modal = false;
        self.batch_merge_queue = Some(BatchMergeQueueState {
            total,
            current_index: 0,
            current_repo: None,
            direction,
            pending,
            results: skipped_results,
        });
        self.advance_batch_merge_queue(cx);
    }

    /// 对所有待合并脏仓一键执行 Stash 暂存并自动继续批量合并
    pub fn stash_all_dirty_and_continue_batch_merge(&mut self, cx: &mut Context<Self>) {
        if self.busy_merge_ops {
            return;
        }
        let dirty_names = self.batch_merge_dirty_repos();
        if dirty_names.is_empty() {
            self.start_batch_merge_action(cx);
            return;
        }
        let targets: Vec<WorkspaceRepoTarget> = dirty_names
            .iter()
            .filter_map(|rn| self.resolve_active_git_repo_target(rn))
            .collect();
        if targets.is_empty() {
            self.git_ops_error = Some("未找到需要 Stash 的仓库".to_string());
            cx.notify();
            return;
        }
        let stash_msg_raw = self.git_stash_msg_input.read(cx).value().trim().to_string();
        let stash_msg = if stash_msg_raw.is_empty() {
            "arbiter auto stash before batch pull".to_string()
        } else {
            stash_msg_raw
        };

        self.busy_merge_ops = true;
        self.git_ops_dirty_prompt = false;
        self.git_ops_error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let mut stashed = Vec::with_capacity(targets.len());
                    for target in targets {
                        match stash_working_tree(&target.repo_path, &stash_msg) {
                            Ok(_) => stashed.push(target.repo_name),
                            Err(e) => return (stashed, Err((target.repo_name, e))),
                        }
                    }
                    (stashed, Ok(()))
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.busy_merge_ops = false;
                let (stashed, outcome) = res;
                for rn in &stashed {
                    app.git_ops_dirty_repos.insert(rn.clone(), false);
                    if app.git_ops_repo_name.as_deref() == Some(rn.as_str()) {
                        app.git_ops_dirty_warning = None;
                    }
                }
                match outcome {
                    Ok(()) => {
                        app.start_batch_merge_action(cx);
                    }
                    Err((failed_repo, e)) => {
                        app.git_ops_error = Some(format!("[{failed_repo}] Stash 失败: {e:#}"));
                        app.git_ops_dirty_prompt = !app.batch_merge_dirty_repos().is_empty();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn finish_batch_merge_queue(
        &mut self,
        results: Vec<(String, BatchMergeOutcomeStatus)>,
        cx: &mut Context<Self>,
    ) {
        let mut merged_cnt = 0usize;
        let mut skipped_cnt = 0usize;
        let mut aborted_cnt = 0usize;
        let mut failed_cnt = 0usize;
        for (_, st) in &results {
            match st {
                BatchMergeOutcomeStatus::Merged(_) => merged_cnt += 1,
                BatchMergeOutcomeStatus::Skipped(_) => skipped_cnt += 1,
                BatchMergeOutcomeStatus::Aborted(_) => aborted_cnt += 1,
                BatchMergeOutcomeStatus::Failed(_) => failed_cnt += 1,
            }
        }
        self.batch_merge_summary = Some(results);
        self.refresh_diffs(cx);
        let mut parts = vec![format!("成功 {merged_cnt} 仓")];
        if skipped_cnt > 0 {
            parts.push(format!("跳过 {skipped_cnt} 仓"));
        }
        if aborted_cnt > 0 {
            parts.push(format!("中止 {aborted_cnt} 仓"));
        }
        if failed_cnt > 0 {
            parts.push(format!("失败 {failed_cnt} 仓"));
        }
        self.set_notice(
            failed_cnt > 0,
            format!("批量合并完成：{}", parts.join("，")),
            cx,
        );
        cx.notify();
    }

    /// 串行推进批量合并队列中的下一仓库（遇冲突暂停并拉起冲突解决器，失败记录后继续后续仓库）
    pub fn advance_batch_merge_queue(&mut self, cx: &mut Context<Self>) {
        if self.busy_merge_ops || self.merge_resolver.is_some() {
            return;
        }
        let Some(mut queue) = self.batch_merge_queue.take() else {
            return;
        };
        let Some(item) = queue.pending.pop_front() else {
            self.finish_batch_merge_queue(queue.results, cx);
            return;
        };
        queue.current_index += 1;
        queue.current_repo = Some(item.repo_name.clone());
        let idx = queue.current_index;
        let total = queue.total;

        let Some(target) = self.resolve_active_git_repo_target(&item.repo_name) else {
            queue.current_repo = None;
            queue.results.push((
                item.repo_name,
                BatchMergeOutcomeStatus::Failed("当前工作区未找到该仓库".to_string()),
            ));
            self.batch_merge_queue = Some(queue);
            self.advance_batch_merge_queue(cx);
            return;
        };

        let default_remote = self
            .git_ops_catalogs
            .get(&item.repo_name)
            .and_then(Self::default_remote_for_catalog)
            .unwrap_or_else(|| "origin".to_string());
        self.batch_merge_queue = Some(queue);
        self.busy_merge_ops = true;
        self.git_busy_label = Some(format!("批量合并 [{idx}/{total}] {}...", item.repo_name));
        cx.notify();

        let repo_name = item.repo_name.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    match item.direction {
                        MergeDirection::PullIntoCurrent => {
                            if is_working_tree_dirty(&target.repo_path)? {
                                anyhow::bail!("工作树存在未提交改动，请先 Stash 或提交后再拉入");
                            }
                            let source_ref = match item.remote.as_deref() {
                                Some(r) if !r.trim().is_empty() => format!("{r}/{}", item.branch),
                                _ => item.branch.clone(),
                            };
                            start_pull_into_current(
                                &target.repo_name,
                                &target.repo_path,
                                &target.origin_repo_path,
                                &source_ref,
                                item.remote.as_deref(),
                            )
                        }
                        MergeDirection::PushToTarget => {
                            let remote_name = item
                                .remote
                                .clone()
                                .filter(|r| !r.trim().is_empty())
                                .unwrap_or(default_remote);
                            start_push_to_target(
                                &target.repo_name,
                                &target.repo_path,
                                &target.origin_repo_path,
                                &remote_name,
                                &item.branch,
                            )
                        }
                    }
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                app.busy_merge_ops = false;
                app.git_busy_label = None;
                match res {
                    Ok(MergeOutcome::Merged { summary }) => {
                        if let Some(ref mut q) = app.batch_merge_queue {
                            q.current_repo = None;
                            q.results
                                .push((repo_name, BatchMergeOutcomeStatus::Merged(summary)));
                        }
                        app.advance_batch_merge_queue(cx);
                    }
                    Ok(MergeOutcome::Conflicts(session)) => {
                        app.show_git_ops_modal = false;
                        app.open_merge_resolver(session, cx);
                        app.set_notice(
                            false,
                            format!(
                                "批量合并 [{idx}/{total}] {repo_name} 产生冲突，请解决后继续剩余队列"
                            ),
                            cx,
                        );
                    }
                    Err(e) => {
                        if let Some(ref mut q) = app.batch_merge_queue {
                            q.current_repo = None;
                            q.results.push((
                                repo_name,
                                BatchMergeOutcomeStatus::Failed(format!("{e:#}")),
                            ));
                        }
                        app.advance_batch_merge_queue(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 先执行 git stash push 保护当前改动，随后自动重试「拉入当前分支」合并
    pub fn stash_and_retry_pull_merge(&mut self, cx: &mut Context<Self>) {
        if self.busy_merge_ops {
            return;
        }
        let Some(repo_name) = self.git_ops_repo_name.clone() else {
            self.git_ops_error = Some("请先选择目标仓库".to_string());
            cx.notify();
            return;
        };
        let Some(target) = self.resolve_active_git_repo_target(&repo_name) else {
            self.git_ops_error = Some(format!("未找到仓库 {repo_name}"));
            cx.notify();
            return;
        };
        let Some(branch) = self
            .git_ops_selected_branch
            .clone()
            .filter(|b| !b.trim().is_empty())
        else {
            self.git_ops_error = Some("请先选择要拉入的源分支".to_string());
            cx.notify();
            return;
        };
        let remote_opt = self.git_ops_selected_remote.clone();
        let source_ref = match remote_opt.as_deref() {
            Some(r) if !r.trim().is_empty() => format!("{r}/{branch}"),
            _ => branch,
        };
        let stash_msg_raw = self.git_stash_msg_input.read(cx).value().trim().to_string();
        let stash_msg = if stash_msg_raw.is_empty() {
            format!("arbiter auto stash before pull {source_ref}")
        } else {
            stash_msg_raw
        };

        self.busy_merge_ops = true;
        self.git_ops_dirty_prompt = false;
        self.git_ops_error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let stash_summary = stash_working_tree(&target.repo_path, &stash_msg)?;
                    let outcome = start_pull_into_current(
                        &target.repo_name,
                        &target.repo_path,
                        &target.origin_repo_path,
                        &source_ref,
                        remote_opt.as_deref(),
                    )?;
                    anyhow::Ok((stash_summary, outcome))
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.busy_merge_ops = false;
                match res {
                    Ok((stash_summary, MergeOutcome::Merged { summary })) => {
                        app.show_git_ops_modal = false;
                        app.git_ops_dirty_warning = None;
                        app.refresh_diffs(cx);
                        app.set_notice(false, format!("{stash_summary}；{summary}"), cx);
                    }
                    Ok((stash_summary, MergeOutcome::Conflicts(session))) => {
                        app.show_git_ops_modal = false;
                        app.git_ops_dirty_warning = None;
                        app.set_notice(false, format!("{stash_summary}；合并产生冲突，已进入冲突解决器"), cx);
                        app.open_merge_resolver(session, cx);
                    }
                    Err(e) => {
                        app.git_ops_error = Some(format!("Stash 或合并失败: {e:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 后台执行双向分支合并（正向拉入当前分支 / 反向受管临时 Worktree 合入目标分支）
    pub fn start_branch_merge_action(&mut self, cx: &mut Context<Self>) {
        if self.busy_merge_ops {
            return;
        }
        let Some(repo_name) = self.git_ops_repo_name.clone() else {
            self.git_ops_error = Some("请先选择目标仓库".to_string());
            cx.notify();
            return;
        };
        let Some(target) = self.resolve_active_git_repo_target(&repo_name) else {
            self.git_ops_error = Some(format!("未找到仓库 {repo_name}"));
            cx.notify();
            return;
        };
        let Some(branch) = self
            .git_ops_selected_branch
            .clone()
            .filter(|b| !b.trim().is_empty())
        else {
            self.git_ops_error = Some("请先选择目标分支".to_string());
            cx.notify();
            return;
        };
        let direction = self.git_ops_direction;
        let remote_opt = self.git_ops_selected_remote.clone();
        let default_remote = self
            .git_ops_branch_catalog
            .as_ref()
            .and_then(|c| {
                c.remotes
                    .iter()
                    .find(|r| r.as_str() == "origin")
                    .or_else(|| c.remotes.first())
                    .cloned()
            })
            .unwrap_or_else(|| "origin".to_string());

        self.busy_merge_ops = true;
        self.git_ops_dirty_prompt = false;
        self.git_ops_error = None;
        cx.notify();

        enum MergeStepResult {
            DirtyBlocked,
            Outcome(MergeOutcome),
        }

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    match direction {
                        MergeDirection::PullIntoCurrent => {
                            if is_working_tree_dirty(&target.repo_path)? {
                                return anyhow::Ok(MergeStepResult::DirtyBlocked);
                            }
                            let source_ref = match remote_opt.as_deref() {
                                Some(r) if !r.trim().is_empty() => format!("{r}/{branch}"),
                                _ => branch,
                            };
                            let out = start_pull_into_current(
                                &target.repo_name,
                                &target.repo_path,
                                &target.origin_repo_path,
                                &source_ref,
                                remote_opt.as_deref(),
                            )?;
                            anyhow::Ok(MergeStepResult::Outcome(out))
                        }
                        MergeDirection::PushToTarget => {
                            let remote_name = remote_opt
                                .filter(|r| !r.trim().is_empty())
                                .unwrap_or(default_remote);
                            let out = start_push_to_target(
                                &target.repo_name,
                                &target.repo_path,
                                &target.origin_repo_path,
                                &remote_name,
                                &branch,
                            )?;
                            anyhow::Ok(MergeStepResult::Outcome(out))
                        }
                    }
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                app.busy_merge_ops = false;
                match res {
                    Ok(MergeStepResult::DirtyBlocked) => {
                        app.git_ops_dirty_prompt = true;
                        app.git_ops_dirty_warning = Some(
                            "当前工作区存在未提交改动，无法直接拉入合并。请点击「先 Stash 并合并」或先提交改动。"
                                .to_string(),
                        );
                    }
                    Ok(MergeStepResult::Outcome(MergeOutcome::Merged { summary })) => {
                        app.show_git_ops_modal = false;
                        app.refresh_diffs(cx);
                        app.set_notice(false, summary, cx);
                    }
                    Ok(MergeStepResult::Outcome(MergeOutcome::Conflicts(session))) => {
                        app.show_git_ops_modal = false;
                        app.open_merge_resolver(session, cx);
                    }
                    Err(e) => {
                        app.git_ops_error = Some(format!("{e:#}"));
                        app.set_notice(true, format!("分支合并失败: {e:#}"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // =========================================================================
    // IDEA 两层分支冲突解决器 & 原生 AI 终端合并状态机
    // =========================================================================

    /// 打开 IDEA 两层冲突解决器（默认进入第一层冲突文件列表）
    pub fn open_merge_resolver(&mut self, session: ActiveMergeSession, cx: &mut Context<Self>) {
        let first_path = session.conflicts.first().map(|c| c.rel_path.clone());
        self.close_all_modals();
        self.merge_resolver_minimized = false;
        self.merge_editor_ranges.set(Vec::new(), cx);
        self.merge_resolver = Some(MergeResolverState {
            session,
            layer: MergeResolverLayer::FileList,
            selected_rel_path: first_path,
            three_way_model: None,
            active_chunk_id: None,
            show_base_pane: false,
            loading_file: false,
            busy_label: None,
            error: None,
            ai_dispatched: false,
            ai_target_agent: None,
            resolved_lang: "text".to_string(),
            has_common_base: true,
        });
        cx.notify();
    }

    /// 挂起冲突解决器窗口（便于切到 Swarm 终端观察 AI 自动合并进度）
    pub fn minimize_merge_resolver(&mut self, cx: &mut Context<Self>) {
        if self.merge_resolver.is_some() {
            self.merge_resolver_minimized = true;
            cx.notify();
        }
    }

    /// 恢复显示挂起的冲突解决器弹窗
    pub fn restore_merge_resolver(&mut self, cx: &mut Context<Self>) {
        if self.merge_resolver.is_some() {
            self.close_all_modals();
            self.merge_resolver_minimized = false;
            cx.notify();
        }
    }

    /// 手动/定时刷新第一层冲突文件列表与 AI 写盘检测状态
    pub fn refresh_merge_conflicts_action(&mut self, cx: &mut Context<Self>) {
        let Some(ref mut resolver) = self.merge_resolver else {
            return;
        };
        if resolver.busy_label.is_some() {
            return;
        }
        let mut session_clone = resolver.session.clone();
        resolver.busy_label = Some("正在扫描冲突文件...".to_string());
        resolver.error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    refresh_conflict_entries(&mut session_clone)?;
                    anyhow::Ok(session_clone.conflicts)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Some(ref mut resolver) = app.merge_resolver {
                    resolver.busy_label = None;
                    match res {
                        Ok(conflicts) => resolver.session.conflicts = conflicts,
                        Err(e) => resolver.error = Some(format!("刷新冲突列表失败: {e:#}")),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 后台轻轮询检测 AI 终端对冲突工作目录的写盘变化，提示用户复核确认
    fn poll_merge_resolver_ai_changes(&mut self, cx: &mut Context<Self>) {
        if self.merge_poll_inflight {
            return;
        }
        let Some(ref resolver) = self.merge_resolver else {
            return;
        };
        if resolver.busy_label.is_some() {
            return;
        }
        let mut session_clone = resolver.session.clone();
        self.merge_poll_inflight = true;

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    refresh_conflict_entries(&mut session_clone)?;
                    anyhow::Ok(session_clone.conflicts)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.merge_poll_inflight = false;
                if let (Some(resolver), Ok(next_conflicts)) = (app.merge_resolver.as_mut(), res)
                    && resolver.busy_label.is_none()
                {
                    let changed = resolver.session.conflicts.len() != next_conflicts.len()
                        || resolver.session.conflicts.iter().zip(&next_conflicts).any(|(a, b)| {
                            a.rel_path != b.rel_path
                                || a.resolved != b.resolved
                                || a.ai_written_pending_review != b.ai_written_pending_review
                                || a.last_mtime_nanos != b.last_mtime_nanos
                        });
                    if changed {
                        resolver.session.conflicts = next_conflicts;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// 在冲突文件列表中按安全侧向直接采用左侧或右侧版本并暂存
    pub fn merge_resolve_use_side_action(
        &mut self,
        rel_path: String,
        side: ConflictSide,
        cx: &mut Context<Self>,
    ) {
        let Some(ref mut resolver) = self.merge_resolver else {
            return;
        };
        if resolver.busy_label.is_some() {
            return;
        }
        let side_label = match side {
            ConflictSide::Left => resolver.session.left_branch.clone(),
            ConflictSide::Right => resolver.session.right_branch.clone(),
        };
        let mut session_clone = resolver.session.clone();
        resolver.busy_label = Some(format!("正在采用 {side_label} 并暂存 {rel_path}..."));
        resolver.error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let rel_for_msg = rel_path.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    resolve_conflict_use_side(&mut session_clone, &rel_path, side)?;
                    anyhow::Ok(session_clone.conflicts)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Some(ref mut resolver) = app.merge_resolver {
                    resolver.busy_label = None;
                    match res {
                        Ok(conflicts) => {
                            resolver.session.conflicts = conflicts;
                            if matches!(
                                &resolver.layer,
                                MergeResolverLayer::ThreeWayEditor { rel_path: p } if p == &rel_for_msg
                            ) {
                                resolver.layer = MergeResolverLayer::FileList;
                                resolver.three_way_model = None;
                                resolver.active_chunk_id = None;
                                app.merge_editor_ranges.set(Vec::new(), cx);
                            }
                            app.set_notice(
                                false,
                                format!("已采用 {side_label} 解决 {rel_for_msg} 并暂存"),
                                cx,
                            );
                        }
                        Err(e) => {
                            resolver.error = Some(format!("采用 {side_label} 失败: {e:#}"));
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 打开第二层三栏可视化合并编辑器（读取三路原始内容并填充结果编辑器）
    pub fn open_three_way_editor_action(
        &mut self,
        rel_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ref mut resolver) = self.merge_resolver else {
            return;
        };
        if resolver.loading_file || resolver.busy_label.is_some() {
            return;
        }
        let session_clone = resolver.session.clone();
        let ai_pending = resolver
            .session
            .conflicts
            .iter()
            .find(|c| c.rel_path == rel_path)
            .is_some_and(|c| c.ai_written_pending_review);
        resolver.selected_rel_path = Some(rel_path.clone());
        resolver.loading_file = true;
        resolver.error = None;
        let wh = window.window_handle();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let rel_clone = rel_path.clone();
            let res = cx
                .background_executor()
                .spawn(async move { read_three_way_contents(&session_clone, &rel_clone) })
                .await;
            let _ = wh.update(cx, |_, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    let Some(ref mut resolver) = app.merge_resolver else {
                        return;
                    };
                    resolver.loading_file = false;
                    match res {
                        Ok(contents) => {
                            if contents.is_binary {
                                resolver.error = Some(format!(
                                    "{rel_path} 为二进制文件，不支持三栏文本合并；请在文件列表直接选择「采用左侧」或「采用右侧」。"
                                ));
                                cx.notify();
                                return;
                            }
                            let mut model = ThreeWayMergeModel::build(
                                contents.base.as_deref(),
                                contents.left.as_deref(),
                                contents.right.as_deref(),
                            );
                            let left_label = resolver.session.left_branch.clone();
                            let right_label = resolver.session.right_branch.clone();
                            let ai_clean = ai_pending
                                && ThreeWayMergeModel::find_conflict_markers(&contents.working)
                                    .is_empty();
                            let first_chunk = if ai_clean {
                                for chunk in &mut model.chunks {
                                    if chunk.resolution == arbiter_git::ChunkResolution::Unresolved {
                                        chunk.resolution = arbiter_git::ChunkResolution::CustomEdited;
                                    }
                                }
                                None
                            } else {
                                model.next_conflict_chunk(None)
                            };
                            let result_text = if ai_clean {
                                contents.working
                            } else {
                                model.render_result_text(&left_label, &right_label)
                            };
                            let lang = editor_lang_for_path(Path::new(&rel_path)).to_string();
                            resolver.has_common_base = contents.base.is_some();
                            resolver.three_way_model = Some(model.clone());
                            resolver.active_chunk_id = first_chunk;
                            resolver.resolved_lang = lang.clone();
                            resolver.layer = MergeResolverLayer::ThreeWayEditor {
                                rel_path: rel_path.clone(),
                            };

                            app.merge_result_editor.update(cx, |ed, cx| {
                                ed.set_readonly(false, cx);
                                ed.set_highlighter(
                                    editor_lang_for_path(Path::new(&rel_path)),
                                    cx,
                                );
                                ed.set_value(&result_text, window, cx);
                            });
                            app.update_merge_editor_decorations(
                                &model,
                                &left_label,
                                &right_label,
                                first_chunk,
                                cx,
                            );
                            if let Some(cid) = first_chunk {
                                let (start_line, _) = model.chunk_line_range_in_result(
                                    cid,
                                    &left_label,
                                    &right_label,
                                );
                                app.scroll_merge_editor_to_line(start_line, window, cx);
                                app.scroll_merge_side_panes_to_chunk(&model, cid);
                            }
                        }
                        Err(e) => {
                            resolver.error = Some(format!("读取三路文件内容失败: {e:#}"));
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    /// 从第二层三栏编辑器返回第一层冲突文件列表
    pub fn close_three_way_to_list(&mut self, cx: &mut Context<Self>) {
        if let Some(ref mut resolver) = self.merge_resolver {
            resolver.layer = MergeResolverLayer::FileList;
            resolver.three_way_model = None;
            resolver.active_chunk_id = None;
            resolver.error = None;
            self.merge_editor_ranges.set(Vec::new(), cx);
            cx.notify();
        }
    }

    /// 一键应用全部无冲突的非冲突块并同步更新结果编辑器
    pub fn apply_non_conflicting_chunks_action(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ref mut resolver) = self.merge_resolver else {
            return;
        };
        let Some(ref mut model) = resolver.three_way_model else {
            return;
        };
        let count = model.apply_non_conflicting();
        self.sync_merge_editor_from_model(window, cx);
        self.set_notice(false, format!("已自动应用 {count} 处无冲突块"), cx);
        cx.notify();
    }

    /// 对三栏编辑器中指定冲突块执行单步决策（采用左/右/双侧/忽略），并自动跳至下一处未解决冲突
    pub fn three_way_chunk_action(
        &mut self,
        chunk_id: usize,
        op: ThreeWayChunkOp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ref mut resolver) = self.merge_resolver else {
            return;
        };
        let Some(ref mut model) = resolver.three_way_model else {
            return;
        };
        match op {
            ThreeWayChunkOp::AcceptLeft => model.accept_side(chunk_id, ConflictSide::Left),
            ThreeWayChunkOp::AcceptRight => model.accept_side(chunk_id, ConflictSide::Right),
            ThreeWayChunkOp::AcceptBothLeftFirst => model.accept_both(chunk_id, true),
            ThreeWayChunkOp::AcceptBothRightFirst => model.accept_both(chunk_id, false),
            ThreeWayChunkOp::IgnoreLeft => model.ignore_side(chunk_id, ConflictSide::Left),
            ThreeWayChunkOp::IgnoreRight => model.ignore_side(chunk_id, ConflictSide::Right),
        }
        resolver.active_chunk_id = model
            .next_conflict_chunk(Some(chunk_id))
            .or_else(|| model.next_conflict_chunk(None));
        self.sync_merge_editor_from_model(window, cx);
        if let Some(next_id) = self
            .merge_resolver
            .as_ref()
            .and_then(|r| r.active_chunk_id)
            && let Some((model_clone, left_l, right_l)) = self.merge_resolver.as_ref().and_then(|r| {
                r.three_way_model.as_ref().map(|m| {
                    (
                        m.clone(),
                        r.session.left_branch.clone(),
                        r.session.right_branch.clone(),
                    )
                })
            })
        {
            let (sl, _) = model_clone.chunk_line_range_in_result(next_id, &left_l, &right_l);
            self.scroll_merge_editor_to_line(sl, window, cx);
            self.scroll_merge_side_panes_to_chunk(&model_clone, next_id);
        }
        cx.notify();
    }

    /// 上/下一处未解决冲突块跳转并高亮居中
    pub fn jump_three_way_conflict(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ref mut resolver) = self.merge_resolver else {
            return;
        };
        let Some(ref model) = resolver.three_way_model else {
            return;
        };
        let next_opt = if forward {
            model.next_conflict_chunk(resolver.active_chunk_id)
        } else {
            model.prev_conflict_chunk(resolver.active_chunk_id)
        };
        let Some(cid) = next_opt else {
            self.set_notice(false, "当前已无更多未解决冲突块", cx);
            return;
        };
        resolver.active_chunk_id = Some(cid);
        let model_clone = model.clone();
        let left_l = resolver.session.left_branch.clone();
        let right_l = resolver.session.right_branch.clone();
        self.update_merge_editor_decorations(&model_clone, &left_l, &right_l, Some(cid), cx);
        let (start_line, _) = model_clone.chunk_line_range_in_result(cid, &left_l, &right_l);
        self.scroll_merge_editor_to_line(start_line, window, cx);
        self.scroll_merge_side_panes_to_chunk(&model_clone, cid);
        cx.notify();
    }

    /// 切换三栏编辑器是否展示公共祖先 (Base) 辅助视图
    pub fn toggle_three_way_base(&mut self, cx: &mut Context<Self>) {
        if let Some(ref mut resolver) = self.merge_resolver {
            resolver.show_base_pane = !resolver.show_base_pane;
            cx.notify();
        }
    }

    /// 校验结果编辑器不含任何残余冲突标记后写盘并 git add 暂存该文件
    pub fn save_three_way_and_stage_action(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ref mut resolver) = self.merge_resolver else {
            return;
        };
        if resolver.busy_label.is_some() {
            return;
        }
        let MergeResolverLayer::ThreeWayEditor { ref rel_path } = resolver.layer else {
            return;
        };
        let rel_path = rel_path.clone();
        let text = self.merge_result_editor.read(cx).text().to_string();
        let markers = ThreeWayMergeModel::find_conflict_markers(&text);
        if !markers.is_empty() {
            let first_zero_based = markers[0].saturating_sub(1);
            let line_list = markers
                .iter()
                .take(5)
                .map(|l| format!("第{l}行"))
                .collect::<Vec<_>>()
                .join("、");
            resolver.error = Some(format!(
                "结果文本仍包含未解决的冲突标记（{line_list}等共 {} 处），已定位到首处标记，请处理后再保存！",
                markers.len()
            ));
            self.scroll_merge_editor_to_line(first_zero_based, window, cx);
            cx.notify();
            return;
        }

        let mut session_clone = resolver.session.clone();
        resolver.busy_label = Some(format!("正在保存并暂存 {rel_path}..."));
        resolver.error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let rel_ret = rel_path.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    write_and_stage_resolved_file(&mut session_clone, &rel_path, &text)?;
                    anyhow::Ok(session_clone.conflicts)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Some(ref mut resolver) = app.merge_resolver {
                    resolver.busy_label = None;
                    match res {
                        Ok(conflicts) => {
                            resolver.session.conflicts = conflicts;
                            resolver.layer = MergeResolverLayer::FileList;
                            resolver.three_way_model = None;
                            resolver.active_chunk_id = None;
                            app.merge_editor_ranges.set(Vec::new(), cx);
                            app.refresh_diffs(cx);
                            app.set_notice(false, format!("已保存并暂存 {rel_ret}"), cx);
                        }
                        Err(e) => {
                            resolver.error = Some(format!("保存并暂存失败: {e:#}"));
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 人工复核 AI 终端写盘后的冲突文件，检查无残余冲突标记后执行 git add 暂存
    pub fn confirm_ai_resolved_file_action(&mut self, rel_path: String, cx: &mut Context<Self>) {
        let Some(ref mut resolver) = self.merge_resolver else {
            return;
        };
        if resolver.busy_label.is_some() {
            return;
        }
        let mut session_clone = resolver.session.clone();
        resolver.busy_label = Some(format!("正在校验并暂存 AI 合并文件 {rel_path}..."));
        resolver.error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let rel_ret = rel_path.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    let abs = session_clone.merge_work_dir.join(&rel_path);
                    if abs.exists() {
                        let content = fs::read_to_string(&abs)
                            .map_err(|e| anyhow::anyhow!("读取 {} 失败: {e}", abs.display()))?;
                        let markers = ThreeWayMergeModel::find_conflict_markers(&content);
                        if !markers.is_empty() {
                            anyhow::bail!(
                                "{rel_path} 仍含 {} 处 Git 冲突标记（首个位于第 {} 行），请先在三栏合并中处理",
                                markers.len(),
                                markers[0]
                            );
                        }
                    }
                    stage_working_file(&mut session_clone, &rel_path)?;
                    anyhow::Ok(session_clone.conflicts)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Some(ref mut resolver) = app.merge_resolver {
                    resolver.busy_label = None;
                    match res {
                        Ok(conflicts) => {
                            resolver.session.conflicts = conflicts;
                            app.refresh_diffs(cx);
                            app.set_notice(false, format!("人工复核通过，已暂存 {rel_ret}"), cx);
                        }
                        Err(e) => {
                            resolver.error = Some(format!("{e:#}"));
                            app.set_notice(true, format!("复核失败: {e:#}"), cx);
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 将指定单个或全部剩余冲突文件与双侧语义组装为 Prompt 并派发给工作区存活 AI CLI 终端协助合并
    pub fn dispatch_ai_merge_action(
        &mut self,
        single_file: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            self.set_notice(true, "请先选择工作区", cx);
            return;
        };
        let Some(ref resolver) = self.merge_resolver else {
            return;
        };
        let pending_files: Vec<String> = resolver
            .session
            .conflicts
            .iter()
            .filter(|c| {
                if let Some(ref target) = single_file {
                    c.rel_path == *target
                } else {
                    !c.resolved
                }
            })
            .map(|c| format!("- `{}` ({:?})", c.rel_path, c.kind))
            .collect();
        if pending_files.is_empty() {
            self.set_notice(false, "当前已无未解决的冲突文件", cx);
            return;
        }
        let repo_name = resolver.session.repo_name.clone();
        let merge_dir = resolver.session.merge_work_dir.clone();
        let direction_desc = match resolver.session.direction {
            MergeDirection::PullIntoCurrent => format!(
                "正向合并：将 `{}` 拉入当前分支 `{}`",
                resolver.session.right_branch, resolver.session.left_branch
            ),
            MergeDirection::PushToTarget => format!(
                "反向合入目标（受管隔离 Worktree）：将 `{}` 合入目标分支 `{}`",
                resolver.session.left_branch, resolver.session.right_branch
            ),
        };
        let prompt_dir = arbiter_home()
            .join("workspaces")
            .join(ws_id.to_string())
            .join("prompts");
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let prompt_file = prompt_dir.join(format!("ai-merge-{ts}.md"));
        let md_doc = format!(
            "# 分支冲突智能合并任务（仓库 {repo_name}）\n\n\
             - 合并场景：{direction_desc}\n\
             - 冲突所在工作目录：`{}`\n\
             - 左侧分支：`{}`\n\
             - 右侧分支：`{}`\n\n\
             ## 待解决冲突文件清单\n\n{}\n\n\
             ## 严格操作规范\n\
             1. 请**直接在上述工作目录中**打开并编辑冲突文件，理解双侧变更意图，去除所有 `<<<<<<<` / `=======` / `>>>>>>>` 冲突标记，保留双方有效逻辑；\n\
             2. **严禁**自行执行 `git add`、`git commit`、`git push`、`git merge --abort`、`git merge --continue` 或切换分支 —— 修改落盘后由 Arbiter 冲突解决器展示「AI 已写入 · 待人工复核」，交由人工核验确认后统一暂存与提交。\n",
            merge_dir.display(),
            resolver.session.left_branch,
            resolver.session.right_branch,
            pending_files.join("\n"),
        );
        if let Err(e) = fs::create_dir_all(&prompt_dir).and_then(|_| fs::write(&prompt_file, &md_doc))
        {
            if let Some(ref mut r) = self.merge_resolver {
                r.error = Some(format!("写入 AI 合并指引文件失败: {e}"));
            }
            cx.notify();
            return;
        }

        let choice = self.board_dispatch_session_for(ws_id);
        let Some((target_agent, newly_spawned)) = self.resolve_board_dispatch_terminal(
            ws_id,
            BoardDispatchRole::Implementer,
            &choice,
            window,
            cx,
        ) else {
            return;
        };

        let short_msg = format!(
            "[Git 冲突智能合并 · {repo_name}] 请先读取上下文指引 `{}`，仅编辑解决 `{}` 下冲突文件中的冲突标记并保存，切勿自行 git add / commit（等待人工复核确认）。",
            prompt_file.display(),
            merge_dir.display()
        );
        match self.hub.dispatch_human_message(ws_id, &target_agent, short_msg) {
            Ok(()) => {
                if let Some(ref mut r) = self.merge_resolver {
                    r.ai_dispatched = true;
                    r.ai_target_agent = Some(target_agent.clone());
                }
                self.merge_resolver_minimized = true;
                self.active_tab = MainTab::Swarm;
                self.activate_workspace_terminal(ws_id, Some(target_agent.clone()));
                let fh = self.ensure_terminal_focus_handle(ws_id, &target_agent, cx);
                fh.focus(window, cx);
                let prefix = if newly_spawned {
                    "已自动启动"
                } else {
                    "已派发"
                };
                self.set_notice(
                    false,
                    format!("{prefix} @{target_agent} 处理冲突合并（解决器已挂起，可在终端查看进度）"),
                    cx,
                );
            }
            Err(e) => {
                if let Some(ref mut r) = self.merge_resolver {
                    r.error = Some(format!("派发 AI 合并失败: {e:#}"));
                }
            }
        }
        cx.notify();
    }

    /// 门禁检查全部冲突文件已解决且人工复核完毕后，提交合并（Push 模式同时推送远端并清理临时 Worktree）
    pub fn finalize_merge_action(&mut self, cx: &mut Context<Self>) {
        let Some(ref mut resolver) = self.merge_resolver else {
            return;
        };
        if resolver.busy_label.is_some() {
            return;
        }
        let unresolved: Vec<String> = resolver
            .session
            .conflicts
            .iter()
            .filter(|c| !c.resolved || c.ai_written_pending_review)
            .map(|c| c.rel_path.clone())
            .collect();
        if !unresolved.is_empty() {
            resolver.error = Some(format!(
                "仍有 {} 个冲突文件未解决或待人工复核确认：{}",
                unresolved.len(),
                unresolved.into_iter().take(4).collect::<Vec<_>>().join("、")
            ));
            cx.notify();
            return;
        }
        let session_clone = resolver.session.clone();
        let session_repo_name = session_clone.repo_name.clone();
        resolver.busy_label = Some("正在完成合并提交与清理...".to_string());
        resolver.error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { finalize_merge_session(&session_clone) })
                .await;
            let _ = this.update(cx, |app, cx| {
                match res {
                    Ok(summary) => {
                        app.merge_resolver = None;
                        app.merge_resolver_minimized = false;
                        app.merge_editor_ranges.set(Vec::new(), cx);
                        if let Some(ref mut q) = app.batch_merge_queue {
                            let repo = q.current_repo.take().unwrap_or(session_repo_name);
                            q.results
                                .push((repo, BatchMergeOutcomeStatus::Merged(summary.clone())));
                            app.advance_batch_merge_queue(cx);
                        } else {
                            app.refresh_diffs(cx);
                            app.set_notice(false, summary, cx);
                        }
                    }
                    Err(e) => {
                        if let Some(ref mut resolver) = app.merge_resolver {
                            resolver.busy_label = None;
                            resolver.error = Some(format!("完成合并失败: {e:#}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 中止当前合并会话，恢复原分支现场并清理临时 Detached Worktree
    pub fn abort_merge_action(&mut self, cx: &mut Context<Self>) {
        let Some(ref mut resolver) = self.merge_resolver else {
            return;
        };
        if resolver.busy_label.is_some() {
            return;
        }
        let session_clone = resolver.session.clone();
        let session_repo_name = session_clone.repo_name.clone();
        resolver.busy_label = Some("正在中止合并并恢复分支现场...".to_string());
        resolver.error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { abort_merge_session(&session_clone) })
                .await;
            let _ = this.update(cx, |app, cx| {
                match res {
                    Ok(()) => {
                        app.merge_resolver = None;
                        app.merge_resolver_minimized = false;
                        app.merge_editor_ranges.set(Vec::new(), cx);
                        if let Some(ref mut q) = app.batch_merge_queue {
                            let repo = q.current_repo.take().unwrap_or(session_repo_name);
                            q.results.push((
                                repo,
                                BatchMergeOutcomeStatus::Aborted(
                                    "已中止合并并恢复分支现场".to_string(),
                                ),
                            ));
                            app.advance_batch_merge_queue(cx);
                        } else {
                            app.refresh_diffs(cx);
                            app.set_notice(false, "已中止本次合并并恢复分支现场", cx);
                        }
                    }
                    Err(e) => {
                        if let Some(ref mut resolver) = app.merge_resolver {
                            resolver.busy_label = None;
                            resolver.error = Some(format!("中止合并失败: {e:#}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn sync_merge_editor_from_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((text, model_clone, left_l, right_l, active_cid)) =
            self.merge_resolver.as_ref().and_then(|r| {
                r.three_way_model.as_ref().map(|m| {
                    let ll = r.session.left_branch.clone();
                    let rl = r.session.right_branch.clone();
                    (m.render_result_text(&ll, &rl), m.clone(), ll, rl, r.active_chunk_id)
                })
            })
        else {
            return;
        };
        self.merge_result_editor.update(cx, |ed, cx| {
            ed.set_value(&text, window, cx);
        });
        self.update_merge_editor_decorations(&model_clone, &left_l, &right_l, active_cid, cx);
    }

    fn update_merge_editor_decorations(
        &self,
        model: &ThreeWayMergeModel,
        left_label: &str,
        right_label: &str,
        active_chunk: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let unresolved = model.unresolved_conflict_indices();
        if unresolved.is_empty() {
            self.merge_editor_ranges.set(Vec::new(), cx);
            return;
        }
        let text = self.merge_result_editor.read(cx).text().clone();
        let mut ranges = Vec::new();
        for cid in unresolved {
            let (sl, el_excl) = model.chunk_line_range_in_result(cid, left_label, right_label);
            if el_excl <= sl {
                continue;
            }
            let start_off = text.line_start_offset(sl);
            let end_off = text
                .line_end_offset(el_excl.saturating_sub(1))
                .max(start_off.saturating_add(1))
                .min(text.len());
            if end_off <= start_off {
                continue;
            }
            let is_active = active_chunk == Some(cid);
            ranges.push(
                RangeDecoration::new(start_off..end_off)
                    .with_style(RangeDecorationStyle::Fill)
                    .with_color(if is_active {
                        hsla(0.02, 0.85, 0.55, 0.24)
                    } else {
                        hsla(0.08, 0.85, 0.55, 0.14)
                    }),
            );
            if is_active {
                ranges.push(
                    RangeDecoration::new(start_off..end_off)
                        .with_style(RangeDecorationStyle::Frame)
                        .with_color(hsla(0.02, 0.90, 0.52, 0.85)),
                );
            }
        }
        self.merge_editor_ranges.set(ranges, cx);
    }

    fn scroll_merge_editor_to_line(
        &self,
        line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.merge_result_editor.update(cx, |ed, cx| {
            let pos = Position::new(line as u32, 0);
            ed.set_cursor_position(pos, window, cx);
            let lh = ed.line_height().map(f32::from).unwrap_or(20.0) as f64;
            let bh = f32::from(ed.input_bounds().size.height) as f64;
            let view_h = if bh > 40.0 { bh } else { 360.0 };
            let target_y = ((line as f64) * lh - view_h * 0.30).max(0.0);
            ed.set_scroll_y_f64(-target_y, cx);
            ed.refresh(cx);
        });
    }

    fn scroll_merge_side_panes_to_chunk(&self, model: &ThreeWayMergeModel, chunk_id: usize) {
        let mut left_y = 0.0_f32;
        let mut right_y = 0.0_f32;
        for chunk in &model.chunks {
            if chunk.id == chunk_id {
                break;
            }
            // 每块头/尾装饰与内边距约 34px，每行约 18px，再加块间距 4px
            left_y += 38.0 + (chunk.left_lines.len().max(1) as f32) * 18.0;
            right_y += 38.0 + (chunk.right_lines.len().max(1) as f32) * 18.0;
        }
        self.merge_left_scroll
            .set_offset(point(px(0.), px(-(left_y - 40.0).max(0.0))));
        self.merge_right_scroll
            .set_offset(point(px(0.), px(-(right_y - 40.0).max(0.0))));
    }

    pub fn dismiss_saved_terminals_prompt(&mut self, ws_id: WorkspaceId, cx: &mut Context<Self>) {
        self.dismissed_restore_workspaces.insert(ws_id);
        cx.notify();
    }

    pub fn clear_saved_terminals_action(&mut self, ws_id: WorkspaceId, cx: &mut Context<Self>) {
        self.hub.clear_saved_terminals(ws_id);
        self.dismissed_restore_workspaces.insert(ws_id);
        self.set_notice(false, "已清除上次保存的 CLI 会话记录", cx);
    }

    pub fn clear_timeline_action(&mut self, ws_id: WorkspaceId, cx: &mut Context<Self>) {
        self.hub.clear_timeline_events(ws_id);
        self.set_notice(false, "已清空当前工作区跨终端协同记录", cx);
    }

    pub fn delete_timeline_item_action(
        &mut self,
        ws_id: WorkspaceId,
        index: usize,
        _cx: &mut Context<Self>,
    ) {
        self.hub.delete_timeline_event(ws_id, index);
    }

    pub fn open_about_modal(&mut self, cx: &mut Context<Self>) {
        self.close_all_modals();
        self.show_about_modal = true;
        cx.notify();
    }

    pub fn open_updater_modal(&mut self, force_check: bool, cx: &mut Context<Self>) {
        self.close_all_modals();
        self.show_updater_modal = true;
        if force_check || (self.updater_result.is_none() && self.updater_busy.is_none()) {
            self.check_github_update_async(!force_check, cx);
        } else {
            cx.notify();
        }
    }

    pub fn toggle_auto_check_update(&mut self, cx: &mut Context<Self>) {
        self.updater_config.auto_check = !self.updater_config.auto_check;
        if !self.updater_config.auto_check {
            self.updater_config.auto_download = false;
        }
        let _ = save_updater_config(&self.updater_config);
        if self.updater_config.auto_check && self.updater_result.is_none() {
            self.check_github_update_async(true, cx);
        } else {
            cx.notify();
        }
    }

    pub fn toggle_auto_download_update(&mut self, cx: &mut Context<Self>) {
        self.updater_config.auto_download = !self.updater_config.auto_download;
        if self.updater_config.auto_download {
            self.updater_config.auto_check = true;
        }
        let _ = save_updater_config(&self.updater_config);

        if self.updater_config.auto_download && self.updater_busy.is_none() {
            let pending_tag = match &self.updater_result {
                Some(Ok(rel)) => {
                    let ignored = self.updater_config.dismissed_tag.as_deref()
                        == Some(rel.latest_tag.as_str())
                        || self.updater_session_dismissed_tag.as_deref()
                            == Some(rel.latest_tag.as_str());
                    let already_ready = self.updater_installed_app.is_some()
                        && self.updater_ready_tag.as_deref() == Some(rel.latest_tag.as_str());
                    if rel.has_update
                        && rel.blocked_reason.is_none()
                        && rel.matched_asset.is_some()
                        && !ignored
                        && !already_ready
                    {
                        Some(rel.latest_tag.clone())
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(tag) = pending_tag {
                self.updater_auto_downloaded_tag = Some(tag);
                self.start_github_update_download(true, cx);
                return;
            } else if self.updater_result.is_none() {
                self.check_github_update_async(true, cx);
                return;
            }
        }
        cx.notify();
    }

    pub fn ignore_update_tag(&mut self, tag: String, cx: &mut Context<Self>) {
        self.updater_config.dismissed_tag = Some(tag.clone());
        self.updater_session_dismissed_tag = Some(tag);
        let _ = save_updater_config(&self.updater_config);
        cx.notify();
    }

    pub fn check_github_update_async(&mut self, silent: bool, cx: &mut Context<Self>) {
        if self.updater_busy.is_some() {
            return;
        }
        let channel = self.updater_config.channel;
        self.updater_last_check_at = Some(Instant::now());
        self.updater_channel_switch_error = None;
        self.updater_busy = Some(format!("正在检查{}更新...", channel.label()));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { check_latest_release(channel) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.updater_busy = None;
                match res {
                    Ok(info) => {
                        if info.channel != app.updater_config.channel {
                            cx.notify();
                            return;
                        }
                        let effective_has_update =
                            info.has_update && info.blocked_reason.is_none();
                        if effective_has_update
                            && app
                                .updater_ready_tag
                                .as_deref()
                                .is_some_and(|t| t != info.latest_tag.as_str())
                        {
                            app.updater_installed_app = None;
                            app.updater_installed_replaced = false;
                            app.updater_ready_tag = None;
                        }

                        if !silent && effective_has_update {
                            app.updater_session_dismissed_tag = None;
                            if app.updater_config.dismissed_tag.as_deref()
                                == Some(info.latest_tag.as_str())
                            {
                                app.updater_config.dismissed_tag = None;
                                let _ = save_updater_config(&app.updater_config);
                            }
                        }

                        let is_ignored = app.updater_config.dismissed_tag.as_deref()
                            == Some(info.latest_tag.as_str())
                            || app.updater_session_dismissed_tag.as_deref()
                                == Some(info.latest_tag.as_str());
                        let already_ready = app.updater_installed_app.is_some()
                            && app.updater_ready_tag.as_deref() == Some(info.latest_tag.as_str());
                        let should_auto_dl = app.updater_config.auto_download
                            && effective_has_update
                            && info.matched_asset.is_some()
                            && !is_ignored
                            && !already_ready
                            && app.updater_auto_downloaded_tag.as_deref()
                                != Some(info.latest_tag.as_str());

                        if !silent {
                            if let Some(ref blocked) = info.blocked_reason {
                                app.set_notice(true, blocked.clone(), cx);
                            } else if let Some(ref hint) = info.empty_repo_hint {
                                app.set_notice(false, hint.clone(), cx);
                            } else if effective_has_update {
                                app.set_notice(
                                    false,
                                    format!(
                                        "发现{}新版本 {}（当前 v{}）",
                                        info.channel.label(),
                                        info.latest_tag,
                                        info.current_version
                                    ),
                                    cx,
                                );
                            } else {
                                app.set_notice(
                                    false,
                                    format!(
                                        "当前 v{} 已是{}最新版本",
                                        info.current_version,
                                        info.channel.label()
                                    ),
                                    cx,
                                );
                            }
                        } else if !should_auto_dl
                            && effective_has_update
                            && !is_ignored
                            && !already_ready
                            && app.updater_last_notified_tag.as_deref()
                                != Some(info.latest_tag.as_str())
                        {
                            app.updater_last_notified_tag = Some(info.latest_tag.clone());
                            app.set_notice(
                                false,
                                format!(
                                    "发现{}新版本 {}（当前 v{}），可点击顶部更新提示升级",
                                    info.channel.label(),
                                    info.latest_tag,
                                    info.current_version
                                ),
                                cx,
                            );
                        }

                        let latest_tag = info.latest_tag.clone();
                        app.updater_result = Some(Ok(info));
                        if should_auto_dl {
                            app.updater_auto_downloaded_tag = Some(latest_tag);
                            app.start_github_update_download(true, cx);
                            return;
                        }
                    }
                    Err(e) => {
                        let msg = format!("{e:#}");
                        if !silent {
                            app.set_notice(true, format!("检查更新失败: {msg}"), cx);
                            app.updater_result = Some(Err(msg));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn switch_update_channel_async(
        &mut self,
        target_channel: ReleaseChannel,
        cx: &mut Context<Self>,
    ) {
        if target_channel == self.updater_config.channel || self.updater_busy.is_some() {
            return;
        }
        self.updater_channel_switch_error = None;
        self.updater_busy = Some(format!("正在校验{}通道目标版本...", target_channel.label()));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { check_latest_release(target_channel) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.updater_busy = None;
                match res {
                    Ok(info) => {
                        if let Some(ref hint) = info.empty_repo_hint {
                            app.updater_channel_switch_error = Some(hint.clone());
                            app.set_notice(true, hint.clone(), cx);
                        } else if let Some(ref reason) = info.blocked_reason {
                            app.updater_channel_switch_error = Some(reason.clone());
                            app.set_notice(true, reason.clone(), cx);
                        } else if !info.has_update {
                            app.updater_config.channel = target_channel;
                            app.updater_channel_switch_error = None;
                            let _ = save_updater_config(&app.updater_config);
                            app.updater_result = Some(Ok(info));
                            app.set_notice(
                                false,
                                format!("已切换为{}通道（当前版本一致）", target_channel.label()),
                                cx,
                            );
                        } else if info.matched_asset.is_none() {
                            let msg = format!(
                                "{}版本 {} 未匹配到当前系统架构的安装包，已取消切换",
                                target_channel.label(),
                                info.latest_tag
                            );
                            app.updater_channel_switch_error = Some(msg.clone());
                            app.set_notice(true, msg, cx);
                        } else {
                            let prev_channel = app.updater_config.channel;
                            app.updater_config.channel = target_channel;
                            app.updater_config.dismissed_tag = None;
                            app.updater_session_dismissed_tag = None;
                            app.updater_last_notified_tag = None;
                            app.updater_ready_tag = None;
                            app.updater_installed_app = None;
                            app.updater_installed_replaced = false;
                            app.updater_auto_downloaded_tag = None;
                            app.updater_channel_switch_error = None;
                            let _ = save_updater_config(&app.updater_config);
                            app.updater_result = Some(Ok(info));
                            app.start_github_update_download_internal(
                                false,
                                Some(prev_channel),
                                cx,
                            );
                            return;
                        }
                    }
                    Err(e) => {
                        let msg = format!("校验{}通道失败: {e:#}", target_channel.label());
                        app.updater_channel_switch_error = Some(msg.clone());
                        app.set_notice(true, msg, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn install_github_update_async(&mut self, cx: &mut Context<Self>) {
        self.start_github_update_download(false, cx);
    }

    fn start_github_update_download(&mut self, silent_bg: bool, cx: &mut Context<Self>) {
        self.start_github_update_download_internal(silent_bg, None, cx);
    }

    fn start_github_update_download_internal(
        &mut self,
        silent_bg: bool,
        rollback_channel: Option<ReleaseChannel>,
        cx: &mut Context<Self>,
    ) {
        if self.updater_busy.is_some() {
            return;
        }
        let Some(Ok(rel)) = self.updater_result.clone() else {
            if !silent_bg {
                self.set_notice(true, "请先检查更新", cx);
            }
            return;
        };
        if let Some(ref reason) = rel.blocked_reason {
            if let Some(prev) = rollback_channel {
                self.updater_config.channel = prev;
                let _ = save_updater_config(&self.updater_config);
            }
            self.updater_channel_switch_error = Some(reason.clone());
            if !silent_bg {
                self.set_notice(true, reason.clone(), cx);
            }
            return;
        }
        if rel.matched_asset.is_none() {
            if let Some(prev) = rollback_channel {
                self.updater_config.channel = prev;
                let _ = save_updater_config(&self.updater_config);
            }
            if !silent_bg {
                self.set_notice(true, "未找到适用于当前系统架构的安装包", cx);
            }
            return;
        }
        self.updater_installed_app = None;
        self.updater_installed_replaced = false;
        self.updater_ready_tag = None;

        let total_bytes = rel.matched_asset.as_ref().map(|a| a.size).unwrap_or(0);
        let init_prog = UpdateDownloadProgress {
            phase: if silent_bg {
                format!("正在后台下载 {}...", rel.latest_tag)
            } else {
                format!("正在连接下载 {}...", rel.latest_tag)
            },
            downloaded_bytes: 0,
            total_bytes,
            speed_bps: 0,
        };
        self.updater_busy = Some(init_prog.phase.clone());
        self.updater_download_progress = Some(init_prog.clone());
        cx.notify();

        let prog_arc = Arc::new(Mutex::new(init_prog));
        let res_arc: Arc<Mutex<Option<anyhow::Result<(PathBuf, bool)>>>> =
            Arc::new(Mutex::new(None));
        let prog_bg = prog_arc.clone();
        let res_bg = res_arc.clone();
        let tag = rel.latest_tag.clone();

        cx.background_executor()
            .spawn(async move {
                let res = download_and_install_release(&rel, |prog| {
                    if let Ok(mut g) = prog_bg.lock() {
                        *g = prog;
                    }
                });
                if let Ok(mut g) = res_bg.lock() {
                    *g = Some(res);
                }
            })
            .detach();

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if let Some(res) = res_arc.lock().ok().and_then(|mut g| g.take()) {
                    let _ = this.update(cx, |app, cx| {
                        app.updater_busy = None;
                        app.updater_download_progress = None;
                        match res {
                            Ok((path, replaced)) => {
                                app.updater_installed_app = Some(path.clone());
                                app.updater_installed_replaced = replaced;
                                app.updater_ready_tag = Some(tag.clone());
                                if replaced {
                                    let notice = if silent_bg {
                                        format!("新版本 {tag} 已在后台准备就绪，点击顶部「重启更新」即可生效")
                                    } else {
                                        format!("已安装 {tag}，请点击「立即重启」")
                                    };
                                    app.set_notice(false, notice, cx);
                                } else {
                                    if !silent_bg {
                                        app.open_path_in_os(path.parent().unwrap_or(&path), cx);
                                    }
                                    let notice = if silent_bg {
                                        format!("新版本 {tag} 安装包已在后台下载完成")
                                    } else {
                                        format!("已下载安装包到: {}", path.display())
                                    };
                                    app.set_notice(false, notice, cx);
                                }
                            }
                            Err(e) => {
                                if let Some(prev) = rollback_channel {
                                    app.updater_config.channel = prev;
                                    let _ = save_updater_config(&app.updater_config);
                                    let msg = format!(
                                        "下载或安装失败，已回滚为{}通道: {e:#}",
                                        prev.label()
                                    );
                                    app.updater_channel_switch_error = Some(msg.clone());
                                    app.set_notice(true, msg, cx);
                                } else if !silent_bg || app.show_updater_modal {
                                    app.set_notice(true, format!("下载安装失败: {e:#}"), cx);
                                }
                            }
                        }
                        cx.notify();
                    });
                    break;
                }
                if let Ok(snap) = prog_arc.lock().map(|g| g.clone())
                    && this
                        .update(cx, |app, cx| {
                            app.updater_busy = Some(snap.phase.clone());
                            app.updater_download_progress = Some(snap);
                            cx.notify();
                        })
                        .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn relaunch_updated_app_action(&mut self, cx: &mut Context<Self>) {
        if !self.collect_all_unsaved_files(cx).is_empty() {
            self.close_all_modals();
            self.show_unsaved_exit_modal = true;
            cx.notify();
            return;
        }
        let Some(target) = self.updater_installed_app.clone() else {
            return;
        };
        match relaunch_app(&target) {
            Ok(()) => {
                self.force_quit_confirmed = true;
                cx.quit();
            }
            Err(e) => {
                self.set_notice(true, format!("重启新版失败: {e:#}"), cx);
            }
        }
    }

    pub fn send_diff_review_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        let Some((repo_name, _repo_path, rel_path)) = self.selected_diff_file.clone() else {
            self.set_notice(true, "请先在左侧选择一个 Diff 文件", cx);
            return;
        };
        let comment = self.diff_comment_input.read(cx).value().trim().to_string();
        if comment.is_empty() {
            return;
        }
        let (target_label, targets) = self.resolved_review_targets(ws_id);
        if targets.is_empty() {
            self.set_notice(true, "当前工作区无在线终端可接收批注", cx);
            return;
        }

        let s = self.diff_sel_start.unwrap_or(1);
        let e = self.diff_sel_end.unwrap_or(s).max(s);
        let snippet = self
            .current_diff
            .as_ref()
            .map(|d| {
                d.lines
                    .iter()
                    .filter(|l| {
                        l.new_line
                            .or(l.old_line)
                            .is_some_and(|ln| ln >= s && ln <= e)
                    })
                    .map(|l| l.text.trim_end_matches('\n'))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        let msg = format_review_comment(&repo_name, &rel_path, s, e, &snippet, &comment);
        if let Some(task_key) = self.diff_reject_task_key.clone() {
            let finding = ReviewFinding {
                id: format!("UI-{s}"),
                severity: "major".to_string(),
                repo: repo_name.clone(),
                file: rel_path.clone(),
                line: s as u32,
                comment: comment.clone(),
                author: "user".to_string(),
                resolved: false,
            };
            match self.hub.flow_reject_task_with_findings(
                ws_id,
                &task_key,
                "user",
                msg,
                vec![finding],
            ) {
                Ok(t) => {
                    self.diff_reject_task_key = None;
                    self.diff_comment_input
                        .update(cx, |i, cx| i.set_value("", window, cx));
                    self.refresh_openspec_snapshot(cx);
                    self.set_notice(
                        false,
                        format!(
                            "已发送 Diff 批注并打回任务 #{}（第 {} 轮返工）",
                            t.key, t.review_rounds
                        ),
                        cx,
                    );
                }
                Err(err) => self.set_notice(true, format!("打回任务失败: {err:#}"), cx),
            }
            return;
        }

        let mut ok_cnt = 0usize;
        let mut last_err = None;
        for agent in &targets {
            match self.hub.dispatch_human_message(ws_id, agent, msg.clone()) {
                Ok(()) => ok_cnt += 1,
                Err(e) => last_err = Some(e),
            }
        }
        if ok_cnt > 0 {
            self.diff_comment_input
                .update(cx, |i, cx| i.set_value("", window, cx));
            self.set_notice(false, format!("已发送批注至 {target_label}"), cx);
        } else if let Some(err) = last_err {
            self.set_notice(true, format!("发送批注失败: {err:#}"), cx);
        }
    }

    pub fn run_global_search(&mut self, cx: &mut Context<Self>) {
        let query = self.search_input.read(cx).value().to_string();
        let (Some(pid), Some(wid)) = (self.active_project_id, self.active_workspace_id) else {
            return;
        };
        if !self.has_any_index_ready(pid, wid) {
            self.ensure_active_index_loaded(cx);
            return;
        }
        let view = self.index_view_for(pid, wid);
        let files = view.search_files(&query, 30);
        let defs = view.search(&query, 30);
        self.search_files = files;
        self.search_defs = defs;
        self.search_selected_idx = 0;
        cx.notify();
    }

    pub fn move_global_search_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let total = self.search_files.len() + self.search_defs.len();
        if total == 0 {
            self.search_selected_idx = 0;
            return;
        }
        let cur = (self.search_selected_idx % total) as isize;
        let next = (cur + delta).rem_euclid(total as isize) as usize;
        self.search_selected_idx = next;
        cx.notify();
    }

    pub fn switch_global_search_column(&mut self, cx: &mut Context<Self>) {
        let files_len = self.search_files.len();
        let defs_len = self.search_defs.len();
        if files_len == 0 || defs_len == 0 {
            return;
        }
        if self.search_selected_idx < files_len {
            self.search_selected_idx = files_len;
        } else {
            self.search_selected_idx = 0;
        }
        cx.notify();
    }

    pub fn confirm_global_search_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let files_len = self.search_files.len();
        let defs_len = self.search_defs.len();
        if files_len + defs_len == 0 {
            return;
        }
        let idx = self.search_selected_idx.min(files_len + defs_len - 1);
        if idx < files_len {
            let p = self.search_files[idx].abs_path.clone();
            self.jump_to_file_location(&p, 0, 0, window, cx);
        } else {
            let d = &self.search_defs[idx - files_len];
            let p = d.file.clone();
            let line = d.line.saturating_sub(1);
            let col = d.col.saturating_sub(1);
            self.jump_to_file_location(&p, line, col, window, cx);
        }
    }

    pub fn build_plugin_context(&self) -> PluginRenderContext {
        let proj = self.active_project();
        let ws = self.active_workspace();
        let ws_id = self.active_workspace_id;

        let (workspace_name, workspace_kind, effective_dir, mounted_repos) = match (&proj, &ws) {
            (Some(p), Some(w)) => {
                let kind = match &w.kind {
                    WorkspaceKind::Physical {
                        worktree_spec: Some(_),
                        ..
                    } => "worktree".to_string(),
                    WorkspaceKind::Physical { .. } => "physical".to_string(),
                    WorkspaceKind::Virtual => "virtual".to_string(),
                };
                let repos = w
                    .worktree_spec()
                    .map(|s| {
                        s.mounted_repos
                            .iter()
                            .map(|r| r.repo_name.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                (
                    w.name.clone(),
                    kind,
                    w.effective_dir(p).display().to_string(),
                    repos,
                )
            }
            _ => (
                "未选择工作区".to_string(),
                "none".to_string(),
                "-".to_string(),
                Vec::new(),
            ),
        };

        let peers = ws_id
            .map(|id| {
                self.hub
                    .list_peers(id)
                    .into_iter()
                    .map(|p| format!("@{}({})", p.agent_name, p.state.label()))
                    .collect()
            })
            .unwrap_or_default();

        PluginRenderContext {
            workspace_name,
            workspace_kind,
            effective_dir,
            mounted_repos,
            peers,
            form_state: self.plugin_form_state.clone(),
        }
    }

    pub fn render_plugin_ui(&self, panel_id: &str) -> anyhow::Result<UiNode> {
        let ctx = self.build_plugin_context();
        self.plugin_host.render_panel(panel_id, &ctx)
    }
}

pub(crate) fn nav_action_title(action: NavAction) -> &'static str {
    match action {
        NavAction::Definition => "选择跳转定义",
        NavAction::Implementation => "选择实现类 / 实现方法",
        NavAction::Super => "选择父类 / 接口定义",
        NavAction::TypeDefinition => "选择类型定义",
        NavAction::Usages => "选择引用目标",
    }
}

pub(crate) fn editor_lang_for_path(path: &Path) -> &'static str {
    match path.extension().and_then(|s| s.to_str()).unwrap_or("") {
        "rs" => "rust",
        "java" => "java",
        "ts" | "vue" => "typescript",
        "tsx" => "tsx",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "py" => "python",
        "toml" => "toml",
        "lua" | "luau" => "lua",
        "md" => "markdown",
        "sh" | "zsh" | "bash" => "bash",
        "diff" | "patch" => "diff",
        _ => "text",
    }
}

fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if matches!(out.components().next_back(), Some(std::path::Component::Normal(_))) {
                    out.pop();
                } else if !out.has_root() {
                    out.push(comp);
                }
            }
            _ => out.push(comp),
        }
    }
    out
}

pub(crate) fn compose_brief_with_attachments(body: &str, attachments: &[PathBuf]) -> String {
    let body_trimmed = body.trim();
    if attachments.is_empty() {
        return body_trimmed.to_string();
    }
    let att_lines: Vec<String> = attachments
        .iter()
        .filter(|p| {
            let full = p.to_string_lossy();
            let full_slash = full.replace('\\', "/");
            if (!full.is_empty() && body_trimmed.contains(full.as_ref()))
                || (!full_slash.is_empty() && body_trimmed.contains(&full_slash))
            {
                return false;
            }
            true
        })
        .map(|p| format!("- `{}`", p.display()))
        .collect();
    if att_lines.is_empty() {
        return body_trimmed.to_string();
    }
    if body_trimmed.is_empty() {
        format!("## 参考文件与附件\n\n{}", att_lines.join("\n"))
    } else {
        format!(
            "{body_trimmed}\n\n## 参考文件与附件\n\n{}",
            att_lines.join("\n")
        )
    }
}

fn collect_subrepo_change_dirs(
    spec_root: &Path,
    change: &str,
    biz_repo_paths: &[PathBuf],
    change_id: Option<&str>,
) -> Vec<PathBuf> {
    let main_dir = spec_root.join("openspec").join("changes").join(change);
    let mut extra_dirs = Vec::new();
    for rp in biz_repo_paths {
        if let Some(sub_dir) = find_subrepo_change_dir(rp, change, change_id)
            && sub_dir != main_dir
            && !extra_dirs.contains(&sub_dir)
        {
            extra_dirs.push(sub_dir);
        }
    }
    extra_dirs
}

fn hash_tasks_md_files(spec_root: &Path, change: &str, extra_dirs: &[PathBuf]) -> u64 {
    let mut hasher = DefaultHasher::new();
    let main_tasks = spec_root
        .join("openspec")
        .join("changes")
        .join(change)
        .join("tasks.md");
    main_tasks.hash(&mut hasher);
    if let Ok(bytes) = fs::read(&main_tasks) {
        bytes.hash(&mut hasher);
    }
    for dir in extra_dirs {
        let p = dir.join("tasks.md");
        p.hash(&mut hasher);
        if let Ok(bytes) = fs::read(&p) {
            bytes.hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn same_normalized_path(a: &Path, b: &Path) -> bool {
    let ca = fs::canonicalize(a).unwrap_or_else(|_| normalize_lexical_path(a));
    let cb = fs::canonicalize(b).unwrap_or_else(|_| normalize_lexical_path(b));
    ca == cb
}

fn read_git_head_short(dir: &Path) -> Option<String> {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

fn checkout_git_branch_clean(
    repo_dir: &Path,
    source_branch: &str,
    local_branch: &str,
) -> anyhow::Result<()> {
    let status_out = Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .args(["status", "--porcelain"])
        .output()
        .map_err(|e| anyhow::anyhow!("检查仓库状态失败 ({}): {e}", repo_dir.display()))?;
    if !status_out.status.success() {
        let stderr = String::from_utf8_lossy(&status_out.stderr);
        anyhow::bail!(
            "检查仓库状态失败 ({}): {}",
            repo_dir.display(),
            stderr.trim()
        );
    }
    if !String::from_utf8_lossy(&status_out.stdout).trim().is_empty() {
        anyhow::bail!(
            "仓库 {} 存在未提交改动，无法自动切换至分支 {}，请先提交或暂存",
            repo_dir.display(),
            source_branch
        );
    }

    let cur_branch = Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    if cur_branch == local_branch {
        return Ok(());
    }

    let local_ref = format!("refs/heads/{local_branch}");
    let local_exists = Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .args(["show-ref", "--verify", "--quiet", &local_ref])
        .output()
        .is_ok_and(|o| o.status.success());

    let checkout_out = if local_exists {
        Command::new("git")
            .arg("-C")
            .arg(repo_dir)
            .args(["checkout", local_branch])
            .output()
    } else if source_branch.starts_with("origin/") {
        Command::new("git")
            .arg("-C")
            .arg(repo_dir)
            .args(["checkout", "-b", local_branch, "--track", source_branch])
            .output()
    } else {
        Command::new("git")
            .arg("-C")
            .arg(repo_dir)
            .args(["checkout", source_branch])
            .output()
    }
    .map_err(|e| anyhow::anyhow!("执行 git checkout 失败 ({}): {e}", repo_dir.display()))?;

    if !checkout_out.status.success() {
        let stdout = String::from_utf8_lossy(&checkout_out.stdout);
        let stderr = String::from_utf8_lossy(&checkout_out.stderr);
        anyhow::bail!(
            "切换分支 {source_branch} 失败 ({}): {}{}",
            repo_dir.display(),
            stderr.trim(),
            if stdout.trim().is_empty() {
                String::new()
            } else {
                format!("\n{}", stdout.trim())
            }
        );
    }
    Ok(())
}

fn today_ymd() -> String {
    let local = now_unix_i64() + 8 * 3600;
    let days = local.div_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let dd = doy - (153 * mp + 2) / 5 + 1;
    let mm = if mp < 10 { mp + 3 } else { mp - 9 };
    let yyyy = (yoe as i64) + era * 400 + if mm <= 2 { 1 } else { 0 };
    format!("{yyyy:04}-{mm:02}-{dd:02}")
}

fn now_unix_i64() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 判断任务是否为纯 `[人工验收]` 任务
pub(crate) fn is_manual_acceptance_task(task: &FlowTask) -> bool {
    task.title.contains("[人工验收]") || task.group.contains("[人工验收]")
}

/// 判断给定派发态与任务列表是否存在活跃并行开发
pub(crate) fn has_active_parallel_dev_state(
    apply_ds: Option<&OpenSpecDispatchState>,
    tasks: &[FlowTask],
) -> bool {
    apply_ds.is_some_and(|ds| ds.active_phase.as_deref() == Some("apply"))
        || tasks
            .iter()
            .any(|t| t.status == SwarmTaskStatus::Doing && !is_manual_acceptance_task(t))
}

/// 格式化 Markdown 附件引用（含空格、括号或非 ASCII 字符的路径统一使用尖括号包裹）
pub(crate) fn format_markdown_attachment_ref(path: &Path, is_image: bool) -> String {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("attachment");
    let path_str = path.to_string_lossy().replace('\\', "/");
    let needs_angles = path_str
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '(' | ')' | '<' | '>' | '#' | '?') || !c.is_ascii());
    let target = if needs_angles {
        let escaped = path_str.replace('>', "%3E");
        format!("<{escaped}>")
    } else {
        path_str
    };
    if is_image {
        format!("![{name}]({target})")
    } else {
        format!("[{name}]({target})")
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// UTF-8 感知的 URL percent-decode（保留 `+` 原义以兼容文件名）
pub(crate) fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 解码 Markdown 图片 URI（剥离外层 `<>`、处理 `file://` 与 percent-decode），远端/data URI 返回 `None`
pub(crate) fn decode_markdown_image_local_path(
    raw: &str,
    base_dir: Option<&Path>,
) -> Option<PathBuf> {
    let trimmed = raw.trim();
    let unwrapped = trimmed
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(trimmed)
        .trim();
    if unwrapped.is_empty() {
        return None;
    }
    let lower = unwrapped.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("data:") {
        return None;
    }
    let without_scheme = unwrapped
        .strip_prefix("file://localhost")
        .or_else(|| unwrapped.strip_prefix("file://"))
        .unwrap_or(unwrapped);
    let resolve = |s: &str| -> PathBuf {
        let p = Path::new(s);
        if p.is_absolute() {
            p.to_path_buf()
        } else if let Some(base) = base_dir {
            base.join(p)
        } else {
            p.to_path_buf()
        }
    };
    let decoded_full = percent_decode_utf8(without_scheme);
    let cand_full = resolve(&decoded_full);
    let clean_raw = without_scheme
        .split(['?', '#'])
        .next()
        .unwrap_or(without_scheme);
    let decoded_clean = percent_decode_utf8(clean_raw);
    let cand_clean = resolve(&decoded_clean);
    if cand_full != cand_clean && cand_full.exists() {
        Some(cand_full)
    } else {
        Some(cand_clean)
    }
}

/// 统一 Markdown 预览 `image_source` 解析回调 helper
pub(crate) fn resolve_markdown_image_source(raw: &str, base_dir: Option<&Path>) -> ImageSource {
    if let Some(local) = decode_markdown_image_local_path(raw, base_dir)
        && local.exists()
    {
        return ImageSource::from(local);
    }
    ImageSource::from(SharedString::from(raw.to_string()))
}

/// 在 `line` 的字节偏移 `start` 处解析 `![...](...)` 或 `[...](...)`，返回 `(end_byte, target_raw)`
fn parse_markdown_link_at(line: &str, start: usize) -> Option<(usize, &str)> {
    let bytes = line.as_bytes();
    let bracket_open = if line[start..].starts_with("![") {
        start + 1
    } else if bytes.get(start) == Some(&b'[') {
        start
    } else {
        return None;
    };
    let mut i = bracket_open + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b']' {
            break;
        }
        i += 1;
    }
    if i >= bytes.len() || bytes.get(i + 1) != Some(&b'(') {
        return None;
    }
    let target_start = i + 2;
    if bytes.get(target_start) == Some(&b'<') {
        let mut j = target_start + 1;
        while j < bytes.len() {
            if bytes[j] == b'>' && bytes.get(j + 1) == Some(&b')') {
                return Some((j + 2, &line[target_start..=j]));
            }
            j += 1;
        }
        return None;
    }
    let mut depth = 1usize;
    let mut j = target_start;
    while j < bytes.len() {
        match bytes[j] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((j + 1, &line[target_start..j]));
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

fn target_matches_removed_path(target_raw: &str, removed_norm: &[String]) -> bool {
    let trimmed = target_raw.trim();
    let unwrapped = trimmed
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(trimmed)
        .trim();
    let without_scheme = unwrapped
        .strip_prefix("file://localhost")
        .or_else(|| unwrapped.strip_prefix("file://"))
        .unwrap_or(unwrapped);
    let decoded = percent_decode_utf8(without_scheme).replace('\\', "/");
    let raw_slash = without_scheme.replace('\\', "/");
    removed_norm
        .iter()
        .any(|p| p == &raw_slash || p == &decoded)
}

/// 删除附件时同步从编辑器正文中移除对应 Markdown 引用
pub(crate) fn remove_attachment_markdown_refs(body: &str, removed_paths: &[PathBuf]) -> String {
    if removed_paths.is_empty() || body.is_empty() {
        return body.to_string();
    }
    let removed_norm: Vec<String> = removed_paths
        .iter()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .filter(|s| !s.is_empty())
        .collect();
    if removed_norm.is_empty() {
        return body.to_string();
    }

    let had_trailing_nl = body.ends_with('\n');
    let mut out_lines: Vec<String> = Vec::new();
    let mut changed = false;

    for line in body.lines() {
        let mut new_line = String::with_capacity(line.len());
        let mut line_removed = false;
        let mut i = 0usize;
        while i < line.len() {
            if let Some((end, target)) = parse_markdown_link_at(line, i)
                && target_matches_removed_path(target, &removed_norm)
            {
                line_removed = true;
                changed = true;
                i = end;
                continue;
            }
            let ch = line[i..].chars().next().unwrap();
            new_line.push(ch);
            i += ch.len_utf8();
        }
        if line_removed {
            let trimmed = new_line.trim();
            if trimmed.is_empty() || trimmed == "-" || trimmed == "*" {
                continue;
            }
            out_lines.push(new_line.trim_end().to_string());
        } else {
            out_lines.push(line.to_string());
        }
    }

    if !changed {
        return body.to_string();
    }
    let mut res = out_lines.join("\n");
    if had_trailing_nl && !res.is_empty() {
        res.push('\n');
    }
    res
}

fn line_has_only_markdown_attachments(s: &str) -> bool {
    let mut rest = String::with_capacity(s.len());
    let mut saw_ref = false;
    let mut i = 0usize;
    while i < s.len() {
        if let Some((end, _)) = parse_markdown_link_at(s, i) {
            saw_ref = true;
            i = end;
            continue;
        }
        let ch = s[i..].chars().next().unwrap();
        rest.push(ch);
        i += ch.len_utf8();
    }
    saw_ref && rest.trim().trim_matches(['-', '*', '•']).trim().is_empty()
}

/// 判断当前 `amend_explore` 进行态对应的 `proposal.md` 是否已相对探索起点更新（版本递增或内容摘要变化）
pub(crate) fn amend_explore_proposal_updated(
    ds: &OpenSpecDispatchState,
    current_version: u32,
    current_sha256: Option<&str>,
) -> bool {
    if ds.active_phase.as_deref() != Some("amend_explore") {
        return false;
    }
    let version_bumped = ds
        .explore_proposal_version
        .is_some_and(|base_ver| current_version > base_ver);
    let sha_changed = current_sha256.is_some_and(|cur_sha| {
        ds.explore_proposal_sha256
            .as_deref()
            .is_some_and(|base_sha| base_sha != cur_sha)
    });
    version_bumped || sha_changed
}

/// 从需求变更正文提取首行简述（清洗 `#` 标题前缀，纯图片/附件无正文时兜底「需求变更修订」）
pub(crate) fn extract_amend_short_summary(reason_raw: &str) -> String {
    for raw_line in reason_raw.lines() {
        let cleaned = raw_line.trim().trim_start_matches('#').trim();
        if cleaned.is_empty() || line_has_only_markdown_attachments(cleaned) {
            continue;
        }
        return cleaned.chars().take(120).collect();
    }
    "需求变更修订".to_string()
}

fn has_image_ext(s: &str) -> bool {
    let Some((_, ext)) = s.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" | "tiff" | "tif" | "heic"
            | "heif"
    )
}

pub(crate) fn should_discard_draft_dir(has_text: bool, attachments_empty: bool) -> bool {
    !has_text && attachments_empty
}

/// 判定纯文本剪贴板内容是否允许触发 macOS `NSPasteboard` 图片兜底（严禁误伤普通文本与多行代码）
pub(crate) fn should_trigger_macos_pasteboard_image_fallback(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    if text.contains('\n') || text.contains('\r') {
        return false;
    }
    if trimmed.chars().all(|c| c == '\u{FFFC}' || c.is_whitespace()) {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("data:image/") && !trimmed.chars().any(char::is_whitespace) {
        return true;
    }
    if (lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("file://"))
        && !trimmed.chars().any(char::is_whitespace)
    {
        let path_part = trimmed.split(['?', '#']).next().unwrap_or(trimmed);
        return has_image_ext(path_part);
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains('\t') {
        return false;
    }
    if let Some((stem, _)) = trimmed.rsplit_once('.')
        && !stem.is_empty()
        && !stem.chars().any(|c| {
            matches!(
                c,
                ';' | '{' | '}' | '(' | ')' | '=' | '<' | '>' | '"' | '\''
            )
        })
        && has_image_ext(trimmed)
    {
        return true;
    }
    false
}

fn path_matches_any_removed_root(path: &Path, removed_roots: &[PathBuf]) -> bool {
    removed_roots.iter().any(|root| path.starts_with(root))
}

fn cleanup_open_tabs_for_removed_paths(
    tabs: &mut Vec<OpenFileTab>,
    removed_roots: &[PathBuf],
) {
    if removed_roots.is_empty() || tabs.is_empty() {
        return;
    }
    tabs.retain(|tab| {
        if tab.virtual_uri.is_some() {
            return true;
        }
        !path_matches_any_removed_root(&tab.path, removed_roots)
    });
}

fn is_lsp_uri_in_removed_roots(uri: &str, removed_roots: &[PathBuf]) -> bool {
    matches!(
        parse_lsp_uri(uri),
        Some(LspTargetUri::File(path)) if path_matches_any_removed_root(&path, removed_roots)
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CleanupInlinePeekOutcome {
    Empty,
    PreviewInvalidated,
    Unchanged,
}

fn cleanup_inline_peek_for_removed_paths(
    peek: &mut crate::inline_peek::InlinePeekState,
    removed_roots: &[PathBuf],
) -> CleanupInlinePeekOutcome {
    let old_selected_idx = peek.selected_idx;
    let mut old_selected_removed = old_selected_idx >= peek.items.len();
    let mut new_selected_idx = None;
    let mut kept = Vec::with_capacity(peek.items.len());

    for (idx, item) in peek.items.drain(..).enumerate() {
        let removed = item
            .path
            .as_deref()
            .is_some_and(|p| path_matches_any_removed_root(p, removed_roots))
            || is_lsp_uri_in_removed_roots(&item.target_uri, removed_roots);
        if removed {
            if idx == old_selected_idx {
                old_selected_removed = true;
            }
            continue;
        }
        if idx == old_selected_idx {
            new_selected_idx = Some(kept.len());
        }
        kept.push(item);
    }

    peek.items = kept;
    if peek.items.is_empty() {
        peek.selected_idx = 0;
        peek.preview = None;
        peek.preview_loading = false;
        return CleanupInlinePeekOutcome::Empty;
    }

    peek.selected_idx = new_selected_idx.unwrap_or_else(|| old_selected_idx.min(peek.items.len() - 1));

    let preview_matches_removed = peek
        .preview
        .as_ref()
        .is_some_and(|pv| is_lsp_uri_in_removed_roots(&pv.target_uri, removed_roots));

    if old_selected_removed || preview_matches_removed {
        peek.preview = None;
        peek.preview_loading = false;
        CleanupInlinePeekOutcome::PreviewInvalidated
    } else {
        CleanupInlinePeekOutcome::Unchanged
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PausedPlanningResumeDecision {
    ResumeNow { source_agent: Option<String> },
    DeferWhileBusy,
    Noop,
}

fn decide_paused_planning_resume(
    ws_busy: bool,
    has_remaining_paused: bool,
    resume_in_flight: bool,
    op_succeeded: bool,
    resume_after_done: bool,
    source_agent: Option<String>,
    pending_agent: Option<Option<String>>,
) -> PausedPlanningResumeDecision {
    if ws_busy {
        if op_succeeded && resume_after_done && !has_remaining_paused && !resume_in_flight {
            return PausedPlanningResumeDecision::DeferWhileBusy;
        }
        return PausedPlanningResumeDecision::Noop;
    }
    if has_remaining_paused || resume_in_flight {
        return PausedPlanningResumeDecision::Noop;
    }
    if op_succeeded && resume_after_done {
        let resolved_agent = source_agent
            .filter(|s| !s.trim().is_empty())
            .or_else(|| pending_agent.flatten().filter(|s| !s.trim().is_empty()));
        return PausedPlanningResumeDecision::ResumeNow {
            source_agent: resolved_agent,
        };
    }
    if let Some(pending) = pending_agent {
        return PausedPlanningResumeDecision::ResumeNow {
            source_agent: pending.filter(|s| !s.trim().is_empty()),
        };
    }
    PausedPlanningResumeDecision::Noop
}

fn format_remove_guard_error(err: &arbiter_workspace::RemoveGuardError) -> String {
    let mut parts = Vec::new();
    if !err.dirty_files.is_empty() {
        parts.push(format!("{} 个已修改/暂存文件", err.dirty_files.len()));
    }
    if !err.untracked_files.is_empty() {
        parts.push(format!("{} 个未追踪文件", err.untracked_files.len()));
    }
    if err.unpushed_commits > 0 {
        parts.push(format!("{} 个未推送提交", err.unpushed_commits));
    }
    if !err.leftover_files.is_empty() {
        parts.push(format!("{} 个残留文件", err.leftover_files.len()));
    }
    let detail = if !parts.is_empty() {
        parts.join("、")
    } else if !err.reasons.is_empty() {
        err.reasons.join("；")
    } else {
        "存在未清理的业务修改或未推送提交".to_string()
    };
    format!(
        "无法安全移除子仓库 {}：{detail}；请先提交/推送，或在代码视图中手动强删",
        err.repo_name
    )
}

pub(crate) fn has_remaining_paused_suggestions(
    suggestions: &[arbiter_swarm::RepoScopeSuggestion],
) -> bool {
    suggestions.iter().any(|s| {
        s.status == arbiter_swarm::RepoScopeSuggestionStatus::Pending && s.paused_planning
    })
}

pub(crate) fn visible_repo_scope_suggestions(
    suggestions: &[arbiter_swarm::RepoScopeSuggestion],
) -> Vec<&arbiter_swarm::RepoScopeSuggestion> {
    suggestions
        .iter()
        .filter(|s| {
            matches!(
                s.status,
                arbiter_swarm::RepoScopeSuggestionStatus::Pending
                    | arbiter_swarm::RepoScopeSuggestionStatus::Applied
                    | arbiter_swarm::RepoScopeSuggestionStatus::ConvertedToRef
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_flow_task(key: &str, title: &str, status: SwarmTaskStatus) -> FlowTask {
        FlowTask {
            key: key.to_string(),
            group: String::new(),
            title: title.to_string(),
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
        }
    }

    #[::core::prelude::v1::test]
    fn test_format_markdown_attachment_ref_special_paths() {
        let p_space = Path::new("/Users/test/Screenshot 2026-12-05 at 10.20.30.png");
        assert_eq!(
            format_markdown_attachment_ref(p_space, true),
            "![Screenshot 2026-12-05 at 10.20.30.png](</Users/test/Screenshot 2026-12-05 at 10.20.30.png>)"
        );

        let p_paren_zh = Path::new("/Users/test/截屏 (1).png");
        assert_eq!(
            format_markdown_attachment_ref(p_paren_zh, true),
            "![截屏 (1).png](</Users/test/截屏 (1).png>)"
        );

        let p_doc = Path::new("/Users/test/设计 文档(v2).pdf");
        assert_eq!(
            format_markdown_attachment_ref(p_doc, false),
            "[设计 文档(v2).pdf](</Users/test/设计 文档(v2).pdf>)"
        );

        let p_plain = Path::new("/tmp/paste-1.png");
        assert_eq!(
            format_markdown_attachment_ref(p_plain, true),
            "![paste-1.png](/tmp/paste-1.png)"
        );
    }

    #[::core::prelude::v1::test]
    fn test_decode_markdown_image_local_path() {
        assert_eq!(
            decode_markdown_image_local_path(
                "</Users/test/Screenshot 2026-12-05 (1).png>",
                None
            ),
            Some(PathBuf::from("/Users/test/Screenshot 2026-12-05 (1).png"))
        );
        assert_eq!(
            decode_markdown_image_local_path(
                "</Users/test/Screenshot%202026-12-05%20%281%29.png>",
                None
            ),
            Some(PathBuf::from("/Users/test/Screenshot 2026-12-05 (1).png"))
        );
        assert_eq!(
            decode_markdown_image_local_path(
                "file:///Users/test/%E6%88%AA%E5%B1%8F%201.png",
                None
            ),
            Some(PathBuf::from("/Users/test/截屏 1.png"))
        );
        assert_eq!(
            decode_markdown_image_local_path(
                "assets/my%20img.png?v=2#top",
                Some(Path::new("/repo/docs"))
            ),
            Some(PathBuf::from("/repo/docs/assets/my img.png"))
        );
        assert_eq!(
            decode_markdown_image_local_path("https://example.com/a.png", None),
            None
        );
    }

    #[::core::prelude::v1::test]
    fn test_extract_amend_short_summary_cleans_headers_and_falls_back() {
        assert_eq!(
            extract_amend_short_summary("### 新增异步 LSP 诊断开关\n详细描述"),
            "新增异步 LSP 诊断开关"
        );
        assert_eq!(
            extract_amend_short_summary("#   调整需求范围  \n"),
            "调整需求范围"
        );
        assert_eq!(
            extract_amend_short_summary("###\n![paste-1.png](</tmp/amend-1/paste-1.png>)\n正文需求"),
            "正文需求"
        );
        assert_eq!(
            extract_amend_short_summary("![paste-1.png](</tmp/amend-1/paste-1.png>)"),
            "需求变更修订"
        );
        assert_eq!(
            extract_amend_short_summary("[spec.pdf](</tmp/amend-1/spec (1).pdf>)\n![a.png](/tmp/a.png)"),
            "需求变更修订"
        );
        assert_eq!(extract_amend_short_summary("   \n  "), "需求变更修订");
    }

    #[::core::prelude::v1::test]
    fn test_remove_attachment_markdown_refs_syncs_editor_body() {
        let p1 = PathBuf::from("/Users/test/Screenshot (1).png");
        let p2 = PathBuf::from("/Users/test/设计 文档.pdf");
        let body = "需求说明如下：\n![Screenshot (1).png](</Users/test/Screenshot (1).png>)\n[设计 文档.pdf](</Users/test/设计 文档.pdf>)\n补充文本";

        let after_rm_p1 = remove_attachment_markdown_refs(body, std::slice::from_ref(&p1));
        assert_eq!(
            after_rm_p1,
            "需求说明如下：\n[设计 文档.pdf](</Users/test/设计 文档.pdf>)\n补充文本"
        );

        let after_rm_all = remove_attachment_markdown_refs(body, &[p1, p2]);
        assert_eq!(after_rm_all, "需求说明如下：\n补充文本");

        assert_eq!(
            remove_attachment_markdown_refs("![a.png](/tmp/a.png)", &[PathBuf::from("/tmp/a.png")]),
            ""
        );
    }

    #[::core::prelude::v1::test]
    fn test_should_trigger_macos_pasteboard_image_fallback() {
        assert!(should_trigger_macos_pasteboard_image_fallback(""));
        assert!(should_trigger_macos_pasteboard_image_fallback("   \t  "));
        assert!(should_trigger_macos_pasteboard_image_fallback("\u{FFFC}"));
        assert!(should_trigger_macos_pasteboard_image_fallback(
            "https://cdn.example.com/pic.png?w=100"
        ));
        assert!(should_trigger_macos_pasteboard_image_fallback(
            "Screenshot 2026-12-05 at 10.20.30.png"
        ));
        assert!(should_trigger_macos_pasteboard_image_fallback(
            "截屏 2026-12-05 10.20.30.heic"
        ));

        // 普通纯文本与多行代码严禁误触发
        assert!(!should_trigger_macos_pasteboard_image_fallback("新增异步 LSP 支持"));
        assert!(!should_trigger_macos_pasteboard_image_fallback("self.value"));
        assert!(!should_trigger_macos_pasteboard_image_fallback(
            "https://example.com/docs/spec"
        ));
        assert!(!should_trigger_macos_pasteboard_image_fallback(
            "fn main() {\n    println!(\"hello\");\n}"
        ));
        assert!(!should_trigger_macos_pasteboard_image_fallback(
            "line 1\nimage.png"
        ));
    }

    #[::core::prelude::v1::test]
    fn test_has_active_parallel_dev_state_filters_manual_acceptance() {
        let manual_doing = make_flow_task(
            "5.2",
            "5.2 [人工验收] 启动 Arbiter 桌面端对照 test-plan.md 完成验收",
            SwarmTaskStatus::Doing,
        );
        let dev_todo = make_flow_task("8.1", "8.1 [本仓开发] 弹窗改造", SwarmTaskStatus::Todo);
        let dev_doing = make_flow_task("8.1", "8.1 [本仓开发] 弹窗改造", SwarmTaskStatus::Doing);

        // 仅剩 [人工验收] Doing 且无 apply 派发时返回 false
        assert!(!has_active_parallel_dev_state(
            None,
            &[manual_doing.clone(), dev_todo]
        ));

        // 存在普通开发 Doing 任务时返回 true
        assert!(has_active_parallel_dev_state(
            None,
            &[manual_doing.clone(), dev_doing]
        ));

        // 存在活跃 "apply" 阶段派发时返回 true
        let apply_ds = OpenSpecDispatchState {
            active_phase: Some("apply".to_string()),
            target_agent: Some("agy-1".to_string()),
            dispatched_at: 100,
            ..Default::default()
        };
        assert!(has_active_parallel_dev_state(
            Some(&apply_ds),
            &[manual_doing]
        ));
    }

    #[::core::prelude::v1::test]
    fn test_amend_explore_proposal_updated_detects_version_and_sha_changes() {
        let ds = OpenSpecDispatchState {
            active_phase: Some("amend_explore".to_string()),
            target_agent: Some("agy-2".to_string()),
            dispatched_at: 100,
            explore_proposal_version: Some(1),
            explore_proposal_sha256: Some("abc".to_string()),
            explore_summary_path: Some(PathBuf::from("/tmp/amend-explore-chg-rev1-summary.md")),
        };

        assert!(!amend_explore_proposal_updated(&ds, 1, Some("abc")));
        assert!(amend_explore_proposal_updated(&ds, 2, Some("abc")));
        assert!(amend_explore_proposal_updated(&ds, 1, Some("def")));
        assert!(amend_explore_proposal_updated(&ds, 2, None));

        let non_explore = OpenSpecDispatchState {
            active_phase: Some("proposal".to_string()),
            ..ds
        };
        assert!(!amend_explore_proposal_updated(&non_explore, 2, Some("def")));
    }

    #[::core::prelude::v1::test]
    fn test_draft_dir_discard_guards_are_independent() {
        let base = std::env::temp_dir().join(format!(
            "arbiter-draft-guard-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let disc_dir = base.join("discovery-100");
        let amend_dir = base.join("amend-200");
        fs::create_dir_all(&disc_dir).unwrap();
        fs::create_dir_all(&amend_dir).unwrap();
        fs::write(amend_dir.join("paste.png"), b"png").unwrap();

        // 场景 A：discovery 为空草稿，amend 有文本或有附件 -> 仅清理 discovery，保留 amend 目录
        assert!(should_discard_draft_dir(false, true));
        assert!(!should_discard_draft_dir(true, true));
        assert!(!should_discard_draft_dir(false, false));

        if should_discard_draft_dir(false, true) {
            remove_discovery_dir_checked(&base, &disc_dir);
        }
        if should_discard_draft_dir(false, false) {
            remove_amend_dir_checked(&base, &amend_dir);
        }
        assert!(!disc_dir.exists(), "空 discovery 草稿目录应被清理");
        assert!(amend_dir.exists(), "含附件的 amend 草稿目录不得被误清理");

        // 场景 B：amend 有正文无附件同样保留
        if should_discard_draft_dir(true, true) {
            remove_amend_dir_checked(&base, &amend_dir);
        }
        assert!(amend_dir.exists(), "含正文的 amend 草稿目录不得被误清理");

        // 场景 C：amend 也为空（无正文且无附件）时才会被清理
        if should_discard_draft_dir(false, true) {
            remove_amend_dir_checked(&base, &amend_dir);
        }
        assert!(!amend_dir.exists(), "双空 amend 草稿目录应被清理");

        let _ = fs::remove_dir_all(&base);
    }

    #[::core::prelude::v1::test]
    fn test_path_matches_any_removed_root_uses_component_boundary() {
        let removed = vec![PathBuf::from("/tmp/wt/app")];
        assert!(path_matches_any_removed_root(
            Path::new("/tmp/wt/app"),
            &removed
        ));
        assert!(path_matches_any_removed_root(
            Path::new("/tmp/wt/app/src/main.rs"),
            &removed
        ));
        assert!(!path_matches_any_removed_root(
            Path::new("/tmp/wt/app-2/src/main.rs"),
            &removed
        ));
        assert!(!path_matches_any_removed_root(
            Path::new("/tmp/wt/other/lib.rs"),
            &removed
        ));
    }

    #[::core::prelude::v1::test]
    fn test_cleanup_open_tabs_preserves_virtual_tabs() {
        let mut tabs = vec![
            OpenFileTab {
                path: PathBuf::from("/tmp/wt/app/src/a.rs"),
                virtual_uri: None,
                kind: OpenFileKind::Text,
                readonly: false,
                disk_content: String::new(),
                draft_content: None,
                dirty: false,
                cursor_line: 0,
                cursor_col: 0,
                doc_view_mode: DocViewMode::Source,
            },
            OpenFileTab {
                path: PathBuf::from("/tmp/wt/app/jdk/String.java"),
                virtual_uri: Some("jdt://contents/String.java".to_string()),
                kind: OpenFileKind::Text,
                readonly: true,
                disk_content: String::new(),
                draft_content: None,
                dirty: false,
                cursor_line: 0,
                cursor_col: 0,
                doc_view_mode: DocViewMode::Source,
            },
            OpenFileTab {
                path: PathBuf::from("/tmp/wt/app-2/src/b.rs"),
                virtual_uri: None,
                kind: OpenFileKind::Text,
                readonly: false,
                disk_content: String::new(),
                draft_content: None,
                dirty: false,
                cursor_line: 0,
                cursor_col: 0,
                doc_view_mode: DocViewMode::Source,
            },
        ];
        cleanup_open_tabs_for_removed_paths(&mut tabs, &[PathBuf::from("/tmp/wt/app")]);
        assert_eq!(tabs.len(), 2);
        assert_eq!(
            tabs[0].virtual_uri.as_deref(),
            Some("jdt://contents/String.java")
        );
        assert_eq!(tabs[1].path, PathBuf::from("/tmp/wt/app-2/src/b.rs"));
    }

    #[::core::prelude::v1::test]
    fn test_repo_scope_suggestion_helpers_paused_and_visibility() {
        use arbiter_swarm::{
            RepoScopeSuggestion, RepoScopeSuggestionKind, RepoScopeSuggestionStatus,
        };
        let s1 = RepoScopeSuggestion {
            id: "1".into(),
            repo_name: "repo-a".into(),
            kind: RepoScopeSuggestionKind::Missing,
            status: RepoScopeSuggestionStatus::Pending,
            reason: "需要修改".into(),
            paused_planning: true,
            source_agent: Some("planner".into()),
            created_at: 1,
            updated_at: 1,
        };
        let s2 = RepoScopeSuggestion {
            id: "2".into(),
            repo_name: "repo-b".into(),
            kind: RepoScopeSuggestionKind::Redundant,
            status: RepoScopeSuggestionStatus::Dismissed,
            reason: "无需修改".into(),
            paused_planning: true,
            source_agent: None,
            created_at: 2,
            updated_at: 2,
        };
        assert!(has_remaining_paused_suggestions(&[s1.clone(), s2.clone()]));
        assert!(!has_remaining_paused_suggestions(&[s2.clone()]));
        assert_eq!(visible_repo_scope_suggestions(&[s1, s2]).len(), 1);
    }

    #[::core::prelude::v1::test]
    fn test_cleanup_inline_peek_handles_file_uri_and_preserves_virtual_uris() {
        use crate::inline_peek::{InlinePeekItem, InlinePeekMode, InlinePeekPreview, InlinePeekState};
        use arbiter_index::{MatchConfidence, path_to_uri_string};

        let removed_root = PathBuf::from("/tmp/wt/repo-removed");
        let kept_root = PathBuf::from("/tmp/wt/repo-kept");
        let removed_file = removed_root.join("src/Foo.java");
        let kept_file = kept_root.join("src/Bar.java");

        let make_local_item = |p: &Path| InlinePeekItem {
            path: Some(p.to_path_buf()),
            target_uri: path_to_uri_string(p),
            display_path: p.display().to_string(),
            file_name: p.file_name().unwrap().to_string_lossy().into_owned(),
            line: 10,
            col: 2,
            preview_snippet: "class Foo".into(),
            category: "定义".into(),
            confidence: MatchConfidence::Exact,
            is_candidate: false,
        };
        let virtual_item = InlinePeekItem {
            path: None,
            target_uri: "jdt://contents/java.base/java/lang/String.class".into(),
            display_path: "[jdt] String.java".into(),
            file_name: "String.java".into(),
            line: 1,
            col: 1,
            preview_snippet: "String".into(),
            category: "定义".into(),
            confidence: MatchConfidence::Exact,
            is_candidate: false,
        };

        // 场景 1：选中项为已移除仓文件，preview.target_uri 为 file:// URI，且列表中仍有虚拟 URI 与保留仓文件
        let mut peek = InlinePeekState {
            mode: InlinePeekMode::Usages,
            symbol: "Foo".into(),
            from_lsp: true,
            collapsed: false,
            items: vec![
                make_local_item(&removed_file),
                virtual_item.clone(),
                make_local_item(&kept_file),
            ],
            selected_idx: 0,
            preview: Some(InlinePeekPreview {
                target_uri: path_to_uri_string(&removed_file),
                title: "Foo.java".into(),
                start_line: 1,
                focus_line: 10,
                lines: vec!["stale source".into()],
                is_readonly_virtual: false,
                error: None,
            }),
            preview_loading: true,
            preview_gen: 1,
            needs_focus: false,
            precise_def_count: 1,
            precise_ref_count: 2,
            candidate_count: 0,
        };

        let outcome = cleanup_inline_peek_for_removed_paths(&mut peek, &[removed_root.clone()]);
        assert_eq!(outcome, CleanupInlinePeekOutcome::PreviewInvalidated);
        assert_eq!(peek.items.len(), 2);
        assert_eq!(
            peek.items[0].target_uri,
            "jdt://contents/java.base/java/lang/String.class"
        );
        assert_eq!(peek.selected_idx, 0);
        assert!(peek.preview.is_none(), "已移除仓的 file:// 预览必须清空");
        assert!(!peek.preview_loading);

        // 场景 2：仅虚拟 URI 预览且选中项为虚拟 URI，清理其它已移除项后应保留预览不被误清
        let mut peek_virtual = InlinePeekState {
            mode: InlinePeekMode::Definition,
            symbol: "String".into(),
            from_lsp: true,
            collapsed: false,
            items: vec![make_local_item(&removed_file), virtual_item],
            selected_idx: 1,
            preview: Some(InlinePeekPreview {
                target_uri: "jdt://contents/java.base/java/lang/String.class".into(),
                title: "[jdt] String.java".into(),
                start_line: 1,
                focus_line: 1,
                lines: vec!["public final class String {}".into()],
                is_readonly_virtual: true,
                error: None,
            }),
            preview_loading: false,
            preview_gen: 2,
            needs_focus: false,
            precise_def_count: 2,
            precise_ref_count: 0,
            candidate_count: 0,
        };
        let outcome2 = cleanup_inline_peek_for_removed_paths(&mut peek_virtual, &[removed_root.clone()]);
        assert_eq!(outcome2, CleanupInlinePeekOutcome::Unchanged);
        assert_eq!(peek_virtual.items.len(), 1);
        assert_eq!(peek_virtual.selected_idx, 0);
        assert!(peek_virtual.preview.is_some(), "jdt:// 虚拟预览应保留");

        // 场景 3：所有 item 都来自已移除仓时返回 Empty
        let mut peek_all_removed = InlinePeekState {
            mode: InlinePeekMode::Definition,
            symbol: "Foo".into(),
            from_lsp: false,
            collapsed: false,
            items: vec![make_local_item(&removed_file)],
            selected_idx: 0,
            preview: None,
            preview_loading: false,
            preview_gen: 3,
            needs_focus: false,
            precise_def_count: 1,
            precise_ref_count: 0,
            candidate_count: 0,
        };
        assert_eq!(
            cleanup_inline_peek_for_removed_paths(&mut peek_all_removed, &[removed_root]),
            CleanupInlinePeekOutcome::Empty
        );
    }

    #[::core::prelude::v1::test]
    fn test_decide_paused_planning_resume_prevents_race_and_reentry() {
        // 1. 仍有在途仓操作时禁止提前续跑，若无剩余暂停建议且当前成功需要续跑则延迟记录
        assert_eq!(
            decide_paused_planning_resume(true, false, false, true, true, Some("planner".into()), None),
            PausedPlanningResumeDecision::DeferWhileBusy
        );
        // 若仍有剩余暂停建议且在途，不延迟记录也不续跑
        assert_eq!(
            decide_paused_planning_resume(true, true, false, true, true, Some("planner".into()), None),
            PausedPlanningResumeDecision::Noop
        );

        // 2. 最后一个普通仓操作(resume_after_done=false)完成时，消费 pending_agent 触发一次续跑
        assert_eq!(
            decide_paused_planning_resume(
                false,
                false,
                false,
                true,
                false,
                None,
                Some(Some("planner".into()))
            ),
            PausedPlanningResumeDecision::ResumeNow {
                source_agent: Some("planner".into())
            }
        );

        // 3. 普通增删仓(resume_after_done=false 且无 pending_agent)绝不误触发续跑
        assert_eq!(
            decide_paused_planning_resume(false, false, false, true, false, None, None),
            PausedPlanningResumeDecision::Noop
        );

        // 4. 续跑已处于 in_flight 状态时防重入
        assert_eq!(
            decide_paused_planning_resume(
                false,
                false,
                true,
                true,
                true,
                Some("planner".into()),
                Some(Some("planner".into()))
            ),
            PausedPlanningResumeDecision::Noop
        );

        // 5. 无 pending_agent 时操作失败不自动续跑
        assert_eq!(
            decide_paused_planning_resume(
                false,
                false,
                false,
                false,
                true,
                Some("planner".into()),
                None
            ),
            PausedPlanningResumeDecision::Noop
        );
        assert_eq!(
            decide_paused_planning_resume(false, false, false, false, false, None, None),
            PausedPlanningResumeDecision::Noop
        );

        // 6. 存在已就绪的 pending_agent 时，另一个在途普通仓操作失败仍不吞掉延迟续跑
        assert_eq!(
            decide_paused_planning_resume(
                false,
                false,
                false,
                false,
                false,
                None,
                Some(Some("planner".into()))
            ),
            PausedPlanningResumeDecision::ResumeNow {
                source_agent: Some("planner".into())
            }
        );
        assert_eq!(
            decide_paused_planning_resume(
                false,
                false,
                false,
                false,
                true,
                Some("other".into()),
                Some(Some("planner".into()))
            ),
            PausedPlanningResumeDecision::ResumeNow {
                source_agent: Some("planner".into())
            }
        );
    }
}
