//! Arbiter 通用低内存插件系统（TOML CLI Provider + Luau + 原生声明式 UiNode）

pub mod commit_ai;
pub mod models;
pub mod openspec;
pub mod provider;
pub mod runtime;
pub mod schema;
pub mod session_title_ai;
pub mod sessions;
pub mod side_chat_ai;
pub mod usage;

pub use commit_ai::{
    CommitAiError, CommitAiIsolatedEnv, CommitAiOutput, CommitAiProbeResult, CommitAiRequest,
    build_commit_ai_prompt, check_codex_managed_policies, generate_commit_message_with_ai,
    probe_eligible_commit_ai_provider, sanitize_ai_commit_message,
};
pub use models::{
    DiscoveredModel, ModelCache, ModelCacheEntry, ModelDiscoveryResult, discover_provider_models,
    hermes_home_path_for_provider, hermes_model_uses_native_routing, is_valid_cli_model_id,
    load_model_cache,
    merge_user_first_models, models_from_provider_entries, probe_hermes_models_in_home,
    provider_model_config_fingerprint, resolve_hermes_inference_provider_for_model,
    resolve_hermes_inference_provider_for_model_in_home, save_model_cache,
};
pub use openspec::{
    ArchiveBaseProbeResult, CODE_REVIEW_SCOPE_GUARD, CandidateRepoInfo, ConsolidateDocsOptions,
    DESIGN_DOCS_FINGERPRINT_PREFIX, DEV_IGNORE_MANUAL_ITEMS_CLAUSE,
    DEV_IGNORE_MANUAL_ITEMS_CLAUSE_FAST, DEV_IGNORE_MANUAL_ITEMS_CLAUSE_PARALLEL,
    GitRemoteProbeResult,
    LEGACY_V2_DESIGN_DOCS_FINGERPRINT_PREFIX,
    OPENSPEC_DESIGN_CRITIC_SCOPE_GUARD, OpenSpecArtifactFileMeta, OpenSpecArtifactItem,
    OpenSpecArtifactStatus, OpenSpecChangeSummary, OpenSpecCliConfig, OpenSpecCliStatus,
    OpenSpecStoreEntry, OpenSpecTaskItem, OpenSpecWorkspaceSnapshot, ParallelApplyTask,
    PendingHubChange, PlanRepoPrecheckResult, ProposalLineDiff, ProposalVersionInfo,
    RepoArchiveBranchInput, RepoArchiveResult, RepoArchiveTarget, RepoScopeDispatchContext,
    RepoSpecUnit, RepoValidateTarget, WorkspaceArchiveReport, WorkspaceValidateReport,
    amend_explore_summary_file_path, append_openspec_task, archive_openspec_change,
    archive_openspec_change_ex, archive_openspec_repo_with_branch_and_mr,
    archive_openspec_workspace_plan, archive_openspec_workspace_with_branches,
    build_openspec_single_task_prompt, check_openspec_doc_cohesion_warnings,
    compute_change_dir_fingerprint, compute_change_dir_fingerprint_multi,
    compute_effective_design_docs_sha256,
    compute_effective_design_docs_sha256_with_primary,
    try_compute_effective_design_docs_sha256_with_primary,
    compute_matching_legacy_effective_design_docs_sha256,
    compute_matching_legacy_effective_design_docs_sha256_with_primary,
    compute_proposal_line_diff, compute_sha256_hex, compute_validate_docs_sha256,
    create_openspec_change, create_openspec_change_ex, delete_openspec_task_by_key,
    dir_has_openspec, discover_openspec_roots, discover_openspec_roots_ex,
    edit_openspec_task_by_key, extract_chinese_proposal_title, extract_proposal_title_from_file,
    extract_task_key, fetch_openspec_instructions, find_subrepo_change_dir, init_openspec_repo,
    is_legacy_design_docs_fingerprint, is_manual_acceptance_entry, is_manual_acceptance_group,
    is_manual_acceptance_title, list_openspec_change_summaries, list_openspec_stores,
    load_openspec_cli_config, load_openspec_workspace, load_openspec_workspace_ex,
    load_openspec_workspace_with_change_id, load_openspec_workspace_with_primary,
    normalize_task_text, openspec_bug_fix_escalate_clause, openspec_cohesive_doc_rules_section,
    openspec_critic_report_clause, openspec_dev_ignore_manual_items_clause,
    openspec_docs_fingerprint, openspec_test_plan_skeleton_section,
    parse_proposal_version_header, parse_tasks_markdown, precheck_plan_repos,
    prepare_openspec_amend_explore_dispatch, prepare_openspec_amend_explore_dispatch_ex,
    prepare_openspec_amend_explore_dispatch_with_prompt_dir,
    prepare_openspec_bug_design_revision_dispatch,
    prepare_openspec_bug_design_revision_dispatch_with_prompt_dir,
    prepare_openspec_bug_triage_dispatch, prepare_openspec_bug_triage_dispatch_with_prompt_dir,
    prepare_openspec_consolidate_dispatch, prepare_openspec_incremental_recompute_dispatch,
    prepare_openspec_incremental_recompute_dispatch_with_bugs,
    prepare_openspec_incremental_recompute_dispatch_with_bugs_and_explore,
    prepare_openspec_incremental_recompute_dispatch_with_bugs_and_prompt_dir,
    prepare_openspec_incremental_recompute_dispatch_with_scope,
    prepare_openspec_incremental_recompute_dispatch_with_scope_and_prompt_dir,
    prepare_openspec_parallel_apply_dispatch, prepare_openspec_parallel_apply_dispatch_ex,
    prepare_openspec_parallel_wave_continue_dispatch,
    prepare_openspec_plan_bundle_dispatch, prepare_openspec_plan_bundle_dispatch_with_scope,
    prepare_openspec_proposal_amend_dispatch, prepare_openspec_proposal_finalize_dispatch,
    prepare_openspec_stage_dispatch,
    prepare_openspec_stage_dispatch_ex, prepare_openspec_stage_dispatch_ex_with_scope,
    prepare_openspec_task_dispatch, prepare_openspec_task_dispatch_ex,
    probe_openspec_cli_status, probe_repo_commits_ahead_of_base,
    probe_spec_repo_remote_proposal, read_git_ref_proposal_content,
    render_bug_regression_case, repo_has_commits_ahead_of_default,
    resolve_archive_target_base_branch, resolve_openspec_install_cmd,
    resolve_openspec_uninstall_cmd, resolve_openspec_upgrade_cmd, resolve_subrepo_change_dir,
    safe_ff_pull_spec_repo, save_openspec_cli_config, scan_pending_hub_changes,
    scan_pending_hub_changes_ex, scan_unmerged_branch_changes_for_root, scan_worktree_spec_units,
    scan_worktree_spec_units_ex, set_openspec_task_done_by_key, suggest_change_slug,
    sync_proposal_from_git_ref, sync_proposal_to_target_repos,
    toggle_openspec_task_done_atomic, toggle_openspec_task_in_file,
    // TODO(wave1-cleanup): 待 arbiter-app 移除旧调用后删除此导出
    upsert_proposal_version_header,
    validate_openspec_change, validate_openspec_workspace, validate_openspec_workspace_ex,
    verify_openspec_task_row_ready,
};
pub use provider::{
    CliProvider, CliVersionStatus, EnvProbeCache, LaunchCommand, ModelSourceMode,
    PromptInjectionConfig, PromptInjectionMode, ProviderModelEntry, ResumeSpec, SessionConfigSpec,
    WorkspacePromptContext, build_collab_prompt, build_launch_command,
    build_launch_command_with_model, build_launch_command_with_model_and_effort,
    build_terminal_resume_shell_cmd, builtin_shell_provider, check_provider_available,
    check_provider_installed, collect_search_paths, collect_shell_env, default_effort_flag_for_bin,
    default_model_flag_for_bin, delete_or_disable_provider_toml, ensure_and_load_providers,
    extract_clean_version, init_or_load_env_probe, is_builtin_provider_id, is_hermes_provider,
    is_non_git_worktree_container_cwd, is_remote_version_newer,
    load_cached_cli_version_statuses, probe_and_check_cli_updates, probe_provider_version,
    provider_has_stop_hook, refresh_env_probe_disk, render_workspace_custom_prompt,
    resolve_effective_install_cmd, resolve_effective_uninstall_cmd, resolve_effective_upgrade_cmd,
    resolve_executable_in_env,
    run_provider_shell_cmd_only, run_provider_shell_task, save_provider_toml, strip_provider_args,
};
pub use runtime::PluginHost;
pub use schema::{
    BadgeVariant, PluginActionResult, PluginManifest, PluginPanelMeta, PluginRenderContext,
    SelectOption, UiNode,
};
pub use sessions::{
    HermesDetectMode, NativeCliSession, NativeTitleAiSource, ResolvedNativeTitle, contains_cjk,
    delete_native_session, detect_live_process_session, detect_live_process_session_with_mode,
    discover_native_sessions, filter_most_specific_paths, find_latest_workspace_session,
    matches_strict_workspace, native_session_exists, pick_preferred_native_title,
    query_session_title, query_session_title_ai_source, rename_native_session,
    resolve_native_title_and_ai_source, session_matches_workspace, short_id_fallback,
    supports_native_session_delete, supports_native_title_probe, workspace_session_match_score,
};
pub use session_title_ai::{is_valid_refined_title, title_ai_cache_retry_open};
pub use side_chat_ai::{
    SideChatAiOutcome, SideChatAiRequest, SideChatHeadlessTarget, SideChatHistoryTurn,
    resolve_side_chat_headless_target, run_side_chat_headless,
};
pub use usage::{
    AgentQuotaCard, QuotaWindowItem, collect_agent_quotas, detect_native_default_model,
    format_reset_unix_cst, init_unqueried_agent_cards, provider_supports_native_quota,
    query_single_agent_native_quota, refresh_single_agent_quota,
};
