use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use arbiter_git::RepoBranchCatalog;
use arbiter_plugin::{ArchiveBaseProbeResult, sync_proposal_to_target_repos};
use arbiter_swarm::{
    FlowCheckItem, FlowCheckKind, FlowCheckStatus, FlowMode, FlowRuntimeOverlay, FlowTask,
    SwarmTaskStatus, overlay_storage_key,
};
use arbiter_workspace::{BaseRefOrigin, ProjectId, WorkspaceId, normalize_branch_short_name};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::board::subbar::{self, SubbarItem};
use crate::modals::render_modern_checkbox;
use crate::state::{
    ArbiterApp, ArchiveBaseSource, ArchiveBranchPushState, ArchiveConfirmStep, CodeSubMode,
    CommitAiInlineStatus, CommitAiSurface, DeliverDrawerTab, DeliverRepoSummary, DeliverScope,
    MainTab, SpecCollabMode, is_manual_acceptance_task, match_file_for_deliver_scope,
    match_file_for_deliver_scope_with_shared_overall,
};
use crate::ui_tokens::{self, UiTokens};

struct ArchiveBasePickerEntry {
    search_input: Entity<InputState>,
    active_popover: std::rc::Rc<RefCell<Option<gpui::WeakEntity<PopoverState>>>>,
    target_repo: std::rc::Rc<RefCell<(String, PathBuf)>>,
}

thread_local! {
    static LAST_DRAWER_WS_ID: Cell<Option<WorkspaceId>> = const { Cell::new(None) };
    static INITIALIZED_DELIVER_DRAWER_WS: RefCell<HashSet<WorkspaceId>> = RefCell::new(HashSet::new());
    static PREFILL_SYNCED_WS: RefCell<HashSet<WorkspaceId>> = RefCell::new(HashSet::new());
    static USER_CLEARED_FILES_WS: RefCell<HashSet<WorkspaceId>> = RefCell::new(HashSet::new());
    static TIMELINE_EXPANDED: Cell<bool> = const { Cell::new(false) };
    static ARCHIVE_BASE_PICKERS: RefCell<std::collections::HashMap<(gpui::WindowId, String), ArchiveBasePickerEntry>> = RefCell::new(std::collections::HashMap::new());
    static ARCHIVE_BRANCH_CATALOGS: RefCell<std::collections::HashMap<PathBuf, RepoBranchCatalog>> = RefCell::new(std::collections::HashMap::new());
    static ARCHIVE_BRANCH_LOADING: RefCell<HashSet<PathBuf>> = RefCell::new(HashSet::new());
    static LAST_AUTO_DRAFT_SIG: RefCell<HashMap<(WorkspaceId, String), (DeliverScope, Vec<String>)>> = RefCell::new(HashMap::new());
    static AI_AUTO_TRIGGERED: RefCell<HashSet<(WorkspaceId, String, u8, Vec<String>)>> =
        RefCell::new(HashSet::new());
}

fn deliver_scope_code(scope: DeliverScope) -> u8 {
    match scope {
        DeliverScope::Requirement => 0,
        DeliverScope::Design => 1,
        DeliverScope::Tasks => 2,
        DeliverScope::Bugs => 3,
        DeliverScope::All => 4,
    }
}

fn mark_ai_auto_triggered(
    ws_id: WorkspaceId,
    repo_name: &str,
    scope: DeliverScope,
    selected_files: &[String],
) -> bool {
    let mut sorted = selected_files.to_vec();
    sorted.sort_unstable();
    AI_AUTO_TRIGGERED.with(|set| {
        set.borrow_mut()
            .insert((ws_id, repo_name.to_string(), deliver_scope_code(scope), sorted))
    })
}

fn clear_ai_auto_triggered_for_ws(ws_id: WorkspaceId) {
    AI_AUTO_TRIGGERED.with(|set| {
        set.borrow_mut().retain(|(w, _, _, _)| *w != ws_id);
    });
}

pub(crate) fn render_commit_ai_inline_status(
    status: Option<CommitAiInlineStatus>,
    theme: &Theme,
) -> Option<AnyElement> {
    let tokens = UiTokens::from_theme(theme);
    match status? {
        CommitAiInlineStatus::Generating => Some(
            div()
                .text_xs()
                .text_color(tokens.info.fg)
                .child("正在生成提交说明…")
                .into_any_element(),
        ),
        CommitAiInlineStatus::Error(reason) => {
            let reason = reason.trim();
            let text = if reason.is_empty() {
                "AI 生成失败，请检查模型设置或稍后重试".to_string()
            } else {
                format!("AI 生成失败：{reason}")
            };
            Some(
                div()
                    .text_xs()
                    .text_color(tokens.danger.fg)
                    .child(text)
                    .into_any_element(),
            )
        }
        CommitAiInlineStatus::Degraded(reason) => {
            let reason = reason.trim();
            let text = if reason.is_empty() {
                "已回退中文兜底提交说明".to_string()
            } else if reason.contains("回退") {
                reason.to_string()
            } else {
                format!("已回退中文兜底提交说明：{reason}")
            };
            Some(
                div()
                    .text_xs()
                    .text_color(tokens.warning.fg)
                    .child(text)
                    .into_any_element(),
            )
        }
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn scope_flow_label(scope: &str) -> &str {
    match scope {
        "requirement" => "需求",
        "design" => "方案",
        "tasks" => "开发",
        "bugs" => "BUG",
        "all" => "全部",
        other => other,
    }
}

fn format_delivery_ts(ts: i64) -> String {
    if ts <= 0 {
        return "--:--".to_string();
    }
    let local = ts + 8 * 3600;
    let secs = local.rem_euclid(86_400);
    format!("{:02}:{:02}", secs / 3600, (secs % 3600) / 60)
}

pub(crate) fn is_local_spec_root_repo(
    collab_mode: SpecCollabMode,
    repo: &DeliverRepoSummary,
    spec_root: Option<&Path>,
) -> bool {
    collab_mode == SpecCollabMode::LocalDir
        && (repo.is_spec_hub || spec_root.is_some_and(|sr| same_path(&repo.repo_path, sr)))
}

pub(crate) fn repo_has_remote_for_deliver(
    app: &ArbiterApp,
    collab_mode: SpecCollabMode,
    repo: &DeliverRepoSummary,
    spec_root: Option<&Path>,
) -> bool {
    if is_local_spec_root_repo(collab_mode, repo, spec_root) {
        return false;
    }
    collab_mode != SpecCollabMode::LocalDir
        || app
            .cached_mounted_biz_repos_with_remote
            .iter()
            .any(|p| same_path(p, &repo.repo_path))
}

fn repo_is_pending_for_deliver(
    app: &ArbiterApp,
    scope: DeliverScope,
    repo: &DeliverRepoSummary,
    collab_mode: SpecCollabMode,
    spec_root: Option<&Path>,
    active_slug: Option<&str>,
) -> bool {
    let local_commit_blocked = collab_mode == SpecCollabMode::LocalDir
        && (scope == DeliverScope::Requirement
            || is_local_spec_root_repo(collab_mode, repo, spec_root));
    if local_commit_blocked {
        return false;
    }
    let has_remote = repo_has_remote_for_deliver(app, collab_mode, repo, spec_root);
    let can_push = has_remote && (repo.ahead > 0 || repo.unpushed_fallback > 0);
    if repo.is_main_direct_spec_hub {
        let chg_dir = repo
            .spec_change_dir_name
            .as_deref()
            .or(active_slug)
            .unwrap_or("");
        let has_matching = repo
            .changed_files
            .iter()
            .take(repo.dirty_cnt)
            .any(|f| match_file_for_deliver_scope(f, scope, chg_dir, true));
        return has_matching || can_push;
    }
    repo.dirty_cnt > 0 || can_push
}

#[allow(dead_code)]
pub(crate) fn clear_drawer_user_cleared_flag(ws_id: WorkspaceId) {
    USER_CLEARED_FILES_WS.with(|set| {
        set.borrow_mut().remove(&ws_id);
    });
}

/// 标记当前工作区的「交付」视图首次默认作用域已由调用方锁定，防首次渲染被覆盖。
pub(crate) fn mark_deliver_view_initialized(ws_id: WorkspaceId) {
    LAST_DRAWER_WS_ID.with(|cell| cell.set(Some(ws_id)));
    INITIALIZED_DELIVER_DRAWER_WS.with(|set| {
        set.borrow_mut().insert(ws_id);
    });
    PREFILL_SYNCED_WS.with(|set| {
        set.borrow_mut().remove(&ws_id);
    });
    USER_CLEARED_FILES_WS.with(|set| {
        set.borrow_mut().remove(&ws_id);
    });
    LAST_AUTO_DRAFT_SIG.with(|map| {
        map.borrow_mut().retain(|(w, _), _| *w != ws_id);
    });
    clear_ai_auto_triggered_for_ws(ws_id);
}

fn ensure_drawer_initial_state(
    app: &mut ArbiterApp,
    ws_id: WorkspaceId,
    cx: &mut Context<ArbiterApp>,
) {
    let ws_changed = LAST_DRAWER_WS_ID.with(|cell| {
        if cell.get() != Some(ws_id) {
            cell.set(Some(ws_id));
            true
        } else {
            false
        }
    });
    let first_init = INITIALIZED_DELIVER_DRAWER_WS.with(|set| set.borrow_mut().insert(ws_id));
    if ws_changed || first_init {
        if ws_changed {
            ARCHIVE_BASE_PICKERS.with(|m| m.borrow_mut().clear());
            ARCHIVE_BRANCH_CATALOGS.with(|m| m.borrow_mut().clear());
            ARCHIVE_BRANCH_LOADING.with(|m| m.borrow_mut().clear());
        }
        USER_CLEARED_FILES_WS.with(|set| set.borrow_mut().remove(&ws_id));
        LAST_AUTO_DRAFT_SIG.with(|map| {
            map.borrow_mut().retain(|(w, _), _| *w != ws_id);
        });
        clear_ai_auto_triggered_for_ws(ws_id);
        PREFILL_SYNCED_WS.with(|set| {
            set.borrow_mut().insert(ws_id);
        });
        let default_scope = app
            .board_prev_sub_view_before_deliver
            .get(&ws_id)
            .copied()
            .map(DeliverScope::from_board_sub_view)
            .unwrap_or_else(|| DeliverScope::from_board_sub_view(app.active_board_sub_view()));
        app.set_deliver_modal_scope(default_scope, cx);
        return;
    }
    let need_prefill = PREFILL_SYNCED_WS.with(|set| set.borrow_mut().insert(ws_id));
    if need_prefill {
        app.set_deliver_modal_scope(app.deliver_modal_scope, cx);
        return;
    }
    let user_cleared = USER_CLEARED_FILES_WS.with(|set| set.borrow().contains(&ws_id));
    if !user_cleared && app.deliver_selected_files.is_empty() {
        app.reset_deliver_selected_files_for_scope(app.deliver_modal_scope);
    }
}

/// 渲染全宽双栏「交付（阶段交付 / 归档收尾）」主工作区视图。
pub(crate) fn render_deliver_view(
    app: &mut ArbiterApp,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = UiTokens::from_theme(&theme);
    let active_tab = app.deliver_drawer_tab;

    let subbar_items = vec![
        SubbarItem::new(
            "deliver-subtab-stage",
            "阶段交付",
            active_tab == DeliverDrawerTab::StageDeliver,
            |this, _, cx| {
                this.deliver_drawer_tab = DeliverDrawerTab::StageDeliver;
                cx.notify();
            },
        ),
        SubbarItem::new(
            "deliver-subtab-archive",
            "归档收尾",
            active_tab == DeliverDrawerTab::Archive,
            |this, _, cx| {
                this.deliver_drawer_tab = DeliverDrawerTab::Archive;
                let already_archived = this.has_executed_irreversible_archive_action()
                    || this.active_workspace_id.is_some_and(|id| {
                        this.is_workspace_archive_completed(
                            &this.hub.flow_get_overlay(id),
                            &this.hub.workspace_flow_config(id),
                        )
                    });
                this.archive_modal_confirm_step = if already_archived {
                    ArchiveConfirmStep::ArchivedPushed
                } else {
                    ArchiveConfirmStep::Overview
                };
                this.refresh_diffs(cx);
                this.refresh_openspec_snapshot(cx);
                cx.notify();
            },
        ),
    ];

    let Some(ws) = app.active_workspace() else {
        let subbar = subbar::render_board_subbar(subbar_items, None, &theme, cx);
        return v_flex()
            .size_full()
            .overflow_hidden()
            .bg(ui_tokens::surface_main(&theme))
            .child(subbar)
            .child(div().flex_1().flex().items_center().justify_center().child(
                ui_tokens::empty_state_view(
                    LucideIcon::FolderGit2,
                    "未选择工作区",
                    "选择工作区后查看",
                    &theme,
                ),
            ))
            .into_any_element();
    };
    let Some(proj) = app.active_project() else {
        let subbar = subbar::render_board_subbar(subbar_items, None, &theme, cx);
        return v_flex()
            .size_full()
            .overflow_hidden()
            .bg(ui_tokens::surface_main(&theme))
            .child(subbar)
            .into_any_element();
    };

    ensure_drawer_initial_state(app, ws.id, cx);

    let ws_id = ws.id;
    let collab_mode = app.current_spec_collab_mode();
    let cfg = app.hub.workspace_flow_config(ws_id);
    let has_active_change = cfg.mode != FlowMode::Scratch && cfg.active_change.is_some();
    let active_slug = has_active_change
        .then(|| {
            cfg.active_change
                .clone()
                .or_else(|| ws.worktree_spec().and_then(|s| s.change_slug.clone()))
        })
        .flatten();
    let archive_completed = active_tab == DeliverDrawerTab::Archive
        && app.is_workspace_archive_completed(&app.hub.flow_get_overlay(ws_id), &cfg);
    let change_badge = if archive_completed {
        "已归档".to_string()
    } else if let Some(slug) = active_slug.as_ref() {
        slug.clone()
    } else if cfg.mode == FlowMode::Scratch {
        "Scratch 模式".to_string()
    } else {
        "未绑定变更".to_string()
    };

    let right_slot = Some(
        h_flex()
            .items_center()
            .gap_2()
            .child(ui_tokens::status_pill(collab_mode.label(), &tokens.info))
            .child(
                div()
                    .px_1p5()
                    .py(px(1.))
                    .rounded(px(ui_tokens::RADIUS_SM))
                    .bg(theme.secondary)
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(tokens.text_secondary)
                    .child(change_badge),
            )
            .into_any_element(),
    );

    let subbar = subbar::render_board_subbar(subbar_items, right_slot, &theme, cx);

    let body = match active_tab {
        DeliverDrawerTab::StageDeliver => {
            render_stage_deliver_tab(app, &proj, &ws, &tokens, &theme, window, cx)
        }
        DeliverDrawerTab::Archive => {
            render_archive_tab(app, &proj, &ws, &tokens, &theme, window, cx)
        }
    };

    v_flex()
        .size_full()
        .overflow_hidden()
        .bg(ui_tokens::surface_main(&theme))
        .child(subbar)
        .child(body)
        .into_any_element()
}

fn render_stage_deliver_tab(
    app: &mut ArbiterApp,
    proj: &arbiter_workspace::RootProject,
    ws: &arbiter_workspace::Workspace,
    tokens: &UiTokens,
    theme: &Theme,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let ws_id = ws.id;
    let scope = app.deliver_modal_scope;
    let collab_mode = app.current_spec_collab_mode();
    let cfg = app.hub.workspace_flow_config(ws_id);
    let overlay = app.hub.flow_get_overlay(ws_id);
    let tasks = app.active_flow_tasks(ws_id);
    let checks = app.hub.flow_checks(ws_id);
    let has_active_change = cfg.mode != FlowMode::Scratch && cfg.active_change.is_some();
    let active_slug = has_active_change
        .then(|| {
            cfg.active_change
                .clone()
                .or_else(|| ws.worktree_spec().and_then(|s| s.change_slug.clone()))
        })
        .flatten();
    let spec_root = app.resolve_active_spec_root_and_change(ws_id).map(|(r, _)| r);
    let archive_irreversible = app.has_executed_irreversible_archive_action()
        || app.is_workspace_archive_completed(&overlay, &cfg);

    let mut repos = app.collect_deliver_repo_summaries(scope);
    repos.sort_by_key(|r| {
        (
            !r.recommended_for_scope,
            r.dirty_cnt == 0 && r.ahead == 0 && r.unpushed_fallback == 0,
        )
    });
    let repo_names: Vec<String> = repos.iter().map(|r| r.repo_name.clone()).collect();

    let pending_repos_cnt = repos
        .iter()
        .filter(|r| {
            repo_is_pending_for_deliver(
                app,
                scope,
                r,
                collab_mode,
                spec_root.as_deref(),
                active_slug.as_deref(),
            )
        })
        .count();
    let total_dirty_files: usize = repos.iter().map(|r| r.dirty_cnt).sum();
    let total_selected_files: usize = app.deliver_selected_files.values().map(|s| s.len()).sum();

    // 仓库级复选（参与「一键提交并推送全部选中仓库」，与单仓卡片/批执行规则严格同源）
    let repo_check_key = |p: &Path| p.to_string_lossy().to_string();
    let is_repo_batch_blocked = |r: &DeliverRepoSummary| -> bool {
        let local_commit_blocked = collab_mode == SpecCollabMode::LocalDir
            && (scope == DeliverScope::Requirement
                || is_local_spec_root_repo(collab_mode, r, spec_root.as_deref()));
        let has_remote = repo_has_remote_for_deliver(app, collab_mode, r, spec_root.as_deref());
        local_commit_blocked || (!has_remote && r.dirty_cnt == 0)
    };
    let is_repo_checked = |app: &ArbiterApp, r: &DeliverRepoSummary| -> bool {
        !is_repo_batch_blocked(r)
            && app
                .deliver_repo_checked
                .get(&(ws_id, repo_check_key(&r.repo_path)))
                .copied()
                .unwrap_or(false)
    };
    let selected_repo_paths: Vec<PathBuf> = repos
        .iter()
        .filter(|r| is_repo_checked(app, r))
        .map(|r| r.repo_path.clone())
        .collect();
    let selected_repo_cnt = selected_repo_paths.len();
    let pending_repo_keys: Vec<String> = repos
        .iter()
        .filter(|r| {
            repo_is_pending_for_deliver(
                app,
                scope,
                r,
                collab_mode,
                spec_root.as_deref(),
                active_slug.as_deref(),
            )
        })
        .map(|r| repo_check_key(&r.repo_path))
        .collect();
    let all_pending_repos_checked = !pending_repo_keys.is_empty()
        && pending_repo_keys
            .iter()
            .all(|k| app.deliver_repo_checked.get(&(ws_id, k.clone())).copied().unwrap_or(false));
    let any_git_busy = app.git_busy_label.is_some() || !app.busy_git_repos.is_empty();
    let change_key = overlay_storage_key(cfg.active_change.as_deref());
    let last_batch_report = app
        .last_deliver_batch_report
        .get(&(ws_id, change_key.clone()))
        .cloned();

    // 1. 顶部 5 档作用域过滤条与紧凑状态摘要
    let scope_tabs = [
        DeliverScope::Requirement,
        DeliverScope::Design,
        DeliverScope::Tasks,
        DeliverScope::Bugs,
        DeliverScope::All,
    ];
    let mut scope_buttons = h_flex().gap_1().items_center().flex_wrap();
    for (idx, sc) in scope_tabs.into_iter().enumerate() {
        let active = scope == sc;
        let btn = Button::new(SharedString::from(format!("drawer-scope-{idx}")))
            .with_size(Size::XSmall)
            .label(sc.label());
        let btn = if active { btn.primary() } else { btn.ghost() };
        scope_buttons = scope_buttons.child(btn.on_click(cx.listener(move |this, _, window, cx| {
            USER_CLEARED_FILES_WS.with(|set| set.borrow_mut().remove(&ws_id));
            LAST_AUTO_DRAFT_SIG.with(|map| {
                map.borrow_mut().retain(|(w, _), _| *w != ws_id);
            });
            this.set_deliver_modal_scope(sc, cx);
            if this.commit_ai_enabled && !archive_irreversible {
                let repos_now = this.collect_deliver_repo_summaries(sc);
                let wh = Some(window.window_handle());
                for r in repos_now {
                    if r.dirty_cnt > 0 {
                        let selected = this.deliver_selected_files_for_repo(&r.repo_path);
                        if !selected.is_empty() {
                            let _ = this.ensure_deliver_commit_input(&r.repo_name, window, cx);
                            mark_ai_auto_triggered(ws_id, &r.repo_name, sc, &selected);
                            this.trigger_ai_commit_message(
                                ws_id,
                                CommitAiSurface::Deliver,
                                r.repo_name,
                                r.repo_path,
                                selected,
                                Some(sc),
                                false,
                                wh,
                                cx,
                            );
                        }
                    }
                }
            }
        })));
    }

    let ai_auto_switch = div()
        .id("deliver-ai-commit-auto-wrap")
        .tooltip(|window, cx| {
            Tooltip::new("开启后随勾选自动调用配置的无头 AI 生成提交说明（关闭后仍可手工点击 ✨ 生成）")
                .build(window, cx)
        })
        .child(
            Switch::new("deliver-ai-commit-auto-switch")
                .with_size(Size::XSmall)
                .checked(app.commit_ai_enabled)
                .label("AI 生成提交说明")
                .on_change(cx.listener(move |this, checked: &bool, window, cx| {
                    this.set_commit_ai_enabled(*checked, cx);
                    if *checked && !archive_irreversible {
                        let cur_scope = this.deliver_modal_scope;
                        let repos_now = this.collect_deliver_repo_summaries(cur_scope);
                        let wh = Some(window.window_handle());
                        for r in repos_now {
                            if r.dirty_cnt > 0 {
                                let selected = this.deliver_selected_files_for_repo(&r.repo_path);
                                if !selected.is_empty() {
                                    this.ensure_deliver_commit_input(&r.repo_name, window, cx);
                                    mark_ai_auto_triggered(
                                        ws_id,
                                        &r.repo_name,
                                        cur_scope,
                                        &selected,
                                    );
                                    this.trigger_ai_commit_message(
                                        ws_id,
                                        CommitAiSurface::Deliver,
                                        r.repo_name,
                                        r.repo_path,
                                        selected,
                                        Some(cur_scope),
                                        false,
                                        wh,
                                        cx,
                                    );
                                }
                            }
                        }
                    }
                })),
        );

    let scope_summary = h_flex()
        .gap_2()
        .items_center()
        .flex_wrap()
        .child(ai_auto_switch)
        .child(if pending_repos_cnt > 0 {
            ui_tokens::status_pill(
                format!("待交付 {pending_repos_cnt}/{} 仓", repos.len()),
                &tokens.warning,
            )
        } else {
            ui_tokens::status_pill("全部仓库已同步", &tokens.success)
        })
        .child(
            div()
                .text_xs()
                .text_color(tokens.text_secondary)
                .child(format!(
                    "作用域：{} · 已选 {total_selected_files}/{total_dirty_files} 文件",
                    scope.label()
                )),
        );

    let scope_bar = h_flex()
        .w_full()
        .flex_shrink_0()
        .px_4()
        .py_2()
        .gap_2()
        .items_center()
        .justify_between()
        .flex_wrap()
        .border_b_1()
        .border_color(tokens.border_subtle)
        .bg(ui_tokens::surface_sidebar(theme))
        .child(scope_buttons)
        .child(scope_summary);

    // 工作区级仓库复选批量交付条
    let pending_keys_for_click = pending_repo_keys.clone();
    let selected_paths_for_click = selected_repo_paths.clone();
    let batch_disabled = selected_repo_cnt == 0 || any_git_busy || archive_irreversible;
    let batch_tooltip = if archive_irreversible {
        "已执行归档，不再批量提交"
    } else if any_git_busy {
        "已有 Git 操作正在执行，请稍候完成"
    } else if selected_repo_cnt == 0 {
        "请先勾选需要提交并推送的仓库"
    } else {
        "按仓库顺序执行临时索引精确提交并推送，单仓失败不影响其余仓库"
    };
    let batch_bar = h_flex()
        .w_full()
        .flex_shrink_0()
        .px_4()
        .py_2()
        .gap_2()
        .items_center()
        .justify_between()
        .flex_wrap()
        .border_b_1()
        .border_color(tokens.border_subtle)
        .bg(ui_tokens::surface_sidebar(theme))
        .child(
            h_flex()
                .gap_1p5()
                .items_center()
                .flex_wrap()
                .child(
                    Button::new("drawer-repo-select-all-pending")
                        .ghost()
                        .with_size(Size::XSmall)
                        .label(if all_pending_repos_checked {
                            "取消全选待交付"
                        } else {
                            "全选待交付仓库"
                        })
                        .disabled(pending_repo_keys.is_empty() || any_git_busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let target = !all_pending_repos_checked;
                            for key in &pending_keys_for_click {
                                this.deliver_repo_checked
                                    .insert((ws_id, key.clone()), target);
                            }
                            cx.notify();
                        })),
                )
                .child(ui_tokens::status_pill(
                    format!("已勾选 {selected_repo_cnt}/{} 仓", repos.len()),
                    if selected_repo_cnt > 0 {
                        &tokens.info
                    } else {
                        &tokens.warning
                    },
                )),
        )
        .child(
            Button::new("drawer-batch-commit-push")
                .primary()
                .with_size(Size::XSmall)
                .icon(LucideIcon::ArrowUpFromLine)
                .label("一键提交并推送全部选中仓库")
                .tooltip(batch_tooltip)
                .disabled(batch_disabled)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if batch_disabled || selected_paths_for_click.is_empty() {
                        return;
                    }
                    this.batch_commit_and_push_selected_repos(
                        selected_paths_for_click.clone(),
                        cx,
                    );
                })),
        );

    // 2. 左栏（360px，独立滚动）：一致性雷达 + 本地需求横幅 + 唯一收口本地自检 + 交付记录时间轴
    let mut left_col = v_flex()
        .id("deliver-drawer-stage-left-scroll")
        .w(px(360.))
        .h_full()
        .flex_shrink_0()
        .overflow_y_scroll()
        .border_r_1()
        .border_color(tokens.border_default)
        .bg(ui_tokens::surface_sidebar(theme))
        .p_3()
        .gap_2p5();

    left_col = left_col.when_some(
        render_consistency_radar(
            has_active_change,
            &overlay,
            &tasks,
            &checks,
            !matches!(
                scope,
                DeliverScope::Tasks | DeliverScope::Bugs | DeliverScope::All
            ),
            tokens,
        ),
        |el, radar| el.child(radar),
    );

    if collab_mode == SpecCollabMode::LocalDir && scope == DeliverScope::Requirement {
        left_col = left_col.child(render_local_requirement_banner(
            app, proj, ws, &cfg, tokens, theme, cx,
        ));
    }

    if matches!(
        scope,
        DeliverScope::Tasks | DeliverScope::Bugs | DeliverScope::All
    ) {
        left_col = left_col.child(render_drawer_checks_fold(
            app,
            ws_id,
            &overlay,
            &checks,
            &repo_names,
            tokens,
            theme,
            cx,
        ));
    }

    left_col = left_col.child(render_delivery_timeline_fold(
        &overlay.deliveries,
        tokens,
        theme,
        cx,
    ));

    // 3. 右主工作区（flex_1，独立滚动）：全宽仓库与单文件精确复选卡片
    let mut right_col = v_flex()
        .id("deliver-drawer-stage-scroll")
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .overflow_y_scroll()
        .bg(ui_tokens::surface_main(theme))
        .p_4()
        .gap_3();

    if let Some(rep) = last_batch_report {
        let all_ok = rep.failed_cnt == 0 && rep.local_only_cnt == 0;
        let only_local_all_ok = rep.failed_cnt == 0 && rep.local_only_cnt > 0;
        let report_title = if rep.failed_cnt == 0 && rep.local_only_cnt == 0 {
            format!("一键提交并推送结果：成功 {} / {} 个仓库", rep.ok_cnt, rep.total)
        } else if rep.failed_cnt == 0 && rep.pushed_cnt == 0 {
            format!(
                "批量提交完成：{} / {} 个仓库仅本地提交（未配置远端，未推送）",
                rep.local_only_cnt, rep.total
            )
        } else {
            format!(
                "批量交付结果：成功 {} / {} 个仓库（已推送 {}，仅本地提交 {}）",
                rep.ok_cnt, rep.total, rep.pushed_cnt, rep.local_only_cnt
            )
        };
        let mut rep_card = v_flex()
            .w_full()
            .p_2p5()
            .gap_1p5()
            .rounded(px(ui_tokens::RADIUS_LG))
            .border_1()
            .border_color(if all_ok {
                tokens.success.border
            } else if only_local_all_ok {
                tokens.warning.border
            } else {
                tokens.danger.border
            })
            .bg(if all_ok {
                tokens.surface_elevated
            } else if only_local_all_ok {
                tokens.warning.bg
            } else {
                tokens.danger.bg
            })
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .flex_wrap()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if all_ok {
                                tokens.success.fg
                            } else if only_local_all_ok {
                                tokens.warning.fg
                            } else {
                                tokens.danger.fg
                            })
                            .child(report_title),
                    )
                    .when(rep.local_only_cnt > 0, |el| {
                        el.child(ui_tokens::status_pill(
                            format!("仅本地提交 {} 个（未推送）", rep.local_only_cnt),
                            &tokens.warning,
                        ))
                    })
                    .when(rep.failed_cnt > 0, |el| {
                        el.child(ui_tokens::status_pill(
                            format!("失败 {} 个", rep.failed_cnt),
                            &tokens.danger,
                        ))
                    }),
            );
        for outcome in &rep.outcomes {
            let tone = if outcome.ok {
                &tokens.success
            } else {
                &tokens.danger
            };
            rep_card = rep_card.child(
                h_flex()
                    .w_full()
                    .p_1p5()
                    .gap_1p5()
                    .items_center()
                    .flex_wrap()
                    .rounded(px(ui_tokens::RADIUS_SM))
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .bg(theme.background)
                    .child(ui_tokens::status_pill(
                        if outcome.ok { "成功" } else { "失败" },
                        tone,
                    ))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tokens.text_primary)
                            .child(outcome.repo_name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(if outcome.ok {
                                theme.muted_foreground
                            } else {
                                tokens.danger.fg
                            })
                            .child(outcome.summary.clone()),
                    ),
            );
        }
        right_col = right_col.child(rep_card);
    }

    if repos.is_empty() {
        right_col = right_col.child(div().flex_1().flex().items_center().justify_center().child(
            ui_tokens::empty_state_view(
                LucideIcon::GitCommitHorizontal,
                "暂无可交付仓库",
                "存在变更时可按文件提交",
                theme,
            ),
        ));
    } else {
        let fallback_slug = active_slug.as_deref().unwrap_or("");
        for repo in &repos {
            right_col = right_col.child(render_deliver_repo_card(
                app,
                ws_id,
                ws.is_worktree(),
                scope,
                collab_mode,
                spec_root.as_deref(),
                fallback_slug,
                archive_irreversible,
                repo,
                tokens,
                theme,
                window,
                cx,
            ));
        }
    }

    v_flex()
        .flex_1()
        .min_h(px(0.))
        .overflow_hidden()
        .child(scope_bar)
        .child(batch_bar)
        .child(
            h_flex()
                .w_full()
                .flex_1()
                .min_h(px(0.))
                .overflow_hidden()
                .child(left_col)
                .child(right_col),
        )
        .into_any_element()
}

fn render_consistency_radar(
    has_active_change: bool,
    overlay: &FlowRuntimeOverlay,
    tasks: &[FlowTask],
    checks: &[FlowCheckItem],
    include_checks: bool,
    tokens: &UiTokens,
) -> Option<AnyElement> {
    let open_bug_cnt = overlay.bugs.iter().filter(|b| b.closed_at.is_none()).count();
    let review_cnt = tasks
        .iter()
        .filter(|t| t.status == SwarmTaskStatus::Review)
        .count();
    let tasks_need_check =
        has_active_change && !tasks.is_empty() && overlay.design_revision > overlay.tasks_synced_design_rev;
    let failed_checks = if include_checks {
        checks
            .iter()
            .filter(|c| c.status == FlowCheckStatus::Failed)
            .count()
    } else {
        0
    };
    let stale_checks = if include_checks {
        checks
            .iter()
            .filter(|c| c.status == FlowCheckStatus::Stale)
            .count()
    } else {
        0
    };

    if !tasks_need_check
        && review_cnt == 0
        && open_bug_cnt == 0
        && failed_checks == 0
        && stale_checks == 0
    {
        return None;
    }

    let mut row = h_flex()
        .w_full()
        .p_2()
        .gap_1p5()
        .items_center()
        .flex_wrap()
        .rounded(px(ui_tokens::RADIUS_MD))
        .border_1()
        .border_color(tokens.border_default)
        .bg(tokens.surface_elevated);

    if tasks_need_check {
        row = row.child(ui_tokens::status_pill("任务待核对", &tokens.warning));
    }
    if review_cnt > 0 {
        row = row.child(ui_tokens::status_pill(
            format!("{review_cnt} 项待审查"),
            &tokens.info,
        ));
    }
    if open_bug_cnt > 0 {
        row = row.child(ui_tokens::status_pill(
            format!("{open_bug_cnt} Bug 未闭"),
            &tokens.warning,
        ));
    }
    if failed_checks > 0 {
        row = row.child(ui_tokens::status_pill(
            format!("{failed_checks} 自检失败"),
            &tokens.danger,
        ));
    } else if stale_checks > 0 {
        row = row.child(ui_tokens::status_pill(
            format!("{stale_checks} 自检需重验"),
            &tokens.warning,
        ));
    }

    Some(row.into_any_element())
}

fn render_local_requirement_banner(
    app: &ArbiterApp,
    proj: &arbiter_workspace::RootProject,
    ws: &arbiter_workspace::Workspace,
    cfg: &arbiter_swarm::WorkspaceFlowConfig,
    tokens: &UiTokens,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let ws_id = ws.id;
    let active_ctx = app.resolve_active_spec_root_and_change(ws_id);
    let biz_repos: Vec<(String, PathBuf)> = ws
        .worktree_spec()
        .map(|spec| {
            spec.business_repos()
                .into_iter()
                .map(|r| (r.repo_name.clone(), r.worktree_path.clone()))
                .collect()
        })
        .unwrap_or_else(|| {
            if !ws.is_worktree() && proj.discovered_repos.len() <= 1 {
                vec![(proj.name.clone(), ws.effective_dir(proj).to_path_buf())]
            } else {
                Vec::new()
            }
        });
    let change_id = ws
        .worktree_spec()
        .and_then(|s| s.change_id.clone())
        .or_else(|| cfg.change_id.clone());
    let can_sync_biz = ws.is_worktree()
        && active_ctx
            .as_ref()
            .is_some_and(|(sr, _)| biz_repos.iter().any(|(_, rp)| !same_path(rp, sr)));

    h_flex()
        .w_full()
        .p_2p5()
        .justify_between()
        .items_center()
        .gap_2()
        .flex_wrap()
        .rounded(px(ui_tokens::RADIUS_MD))
        .border_1()
        .border_color(tokens.info.border)
        .bg(tokens.info.bg)
        .child(
            v_flex()
                .flex_1()
                .min_w(px(0.))
                .gap_0p5()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.info.fg)
                        .child("本地模式 · 不提交 Git"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.foreground)
                        .child("需求提案已落盘本地目录，无需 Git 提交或推送。"),
                ),
        )
        .when(can_sync_biz, |el| {
            let (spec_root, slug) = active_ctx.clone().unwrap();
            let repos_sync = biz_repos.clone();
            let cid = change_id.clone();
            el.child(
                Button::new("drawer-sync-proposal-biz")
                    .secondary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::FolderSync)
                    .label("同步提案至各业务仓")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        match sync_proposal_to_target_repos(
                            &spec_root,
                            &slug,
                            &repos_sync,
                            cid.as_deref(),
                        ) {
                            Ok(written) => {
                                this.hub.refresh_workspace_prompt_files(ws_id);
                                this.refresh_openspec_snapshot(cx);
                                this.refresh_diffs(cx);
                                if written.is_empty() {
                                    this.set_notice(false, "各业务仓提案已是最新", cx);
                                } else {
                                    this.set_notice(
                                        false,
                                        format!("已同步提案至 {} 个业务仓", written.len()),
                                        cx,
                                    );
                                }
                            }
                            Err(e) => {
                                this.set_notice(true, format!("同步提案失败: {e:#}"), cx);
                            }
                        }
                        cx.notify();
                    })),
            )
        })
        .into_any_element()
}

fn render_drawer_checks_fold(
    app: &ArbiterApp,
    ws_id: WorkspaceId,
    overlay: &FlowRuntimeOverlay,
    checks: &[FlowCheckItem],
    repo_names: &[String],
    tokens: &UiTokens,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let app_weak = cx.weak_entity();
    let expanded = app.deliver_modal_checks_expanded;
    let is_validating = app.busy_validate_ws.contains(&ws_id);
    let val_state = app.resolve_validate_report_for(ws_id, overlay);
    let cur_kind = app.check_new_kind;
    let cur_repo = app.check_new_repo.clone();

    let passed_cnt = checks
        .iter()
        .filter(|c| c.status == FlowCheckStatus::Passed)
        .count();
    let failed_cnt = checks
        .iter()
        .filter(|c| c.status == FlowCheckStatus::Failed)
        .count();
    let stale_cnt = checks
        .iter()
        .filter(|c| c.status == FlowCheckStatus::Stale)
        .count();
    let pending_cnt = checks
        .iter()
        .filter(|c| matches!(c.status, FlowCheckStatus::Pending | FlowCheckStatus::Running))
        .count();

    let summary_text = if stale_cnt > 0 {
        format!("通过 {passed_cnt} · 失败 {failed_cnt} · 需重验 {stale_cnt} · 待执行 {pending_cnt}")
    } else {
        format!("通过 {passed_cnt} · 失败 {failed_cnt} · 待执行 {pending_cnt}")
    };

    let header = h_flex()
        .id("drawer-checks-fold-toggle")
        .px_2p5()
        .py_2()
        .justify_between()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .on_click(cx.listener(|this, _, _, cx| {
            this.deliver_modal_checks_expanded = !this.deliver_modal_checks_expanded;
            cx.notify();
        }))
        .child(
            h_flex()
                .gap_1p5()
                .items_center()
                .flex_wrap()
                .flex_1()
                .min_w(px(0.))
                .child(
                    Icon::new(if expanded {
                        LucideIcon::ChevronDown
                    } else {
                        LucideIcon::ChevronRight
                    })
                    .size(px(14.))
                    .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.text_primary)
                        .child("本地自检"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(if failed_cnt > 0 {
                            tokens.danger.fg
                        } else if stale_cnt > 0 {
                            tokens.warning.fg
                        } else {
                            theme.muted_foreground
                        })
                        .child(summary_text),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if expanded { "收起" } else { "展开" }),
        );

    let mut box_col = v_flex()
        .rounded(px(ui_tokens::RADIUS_LG))
        .border_1()
        .border_color(if failed_cnt > 0 {
            tokens.danger.border
        } else {
            tokens.border_default
        })
        .bg(tokens.surface_elevated)
        .child(header);

    if !expanded {
        return box_col.into_any_element();
    }

    let add_bar = v_flex()
        .px_2p5()
        .py_2()
        .gap_1p5()
        .border_t_1()
        .border_b_1()
        .border_color(tokens.border_default)
        .child(
            h_flex()
                .gap_1p5()
                .items_center()
                .flex_wrap()
                .child(
                    Button::new("drawer-check-kind-picker")
                        .secondary()
                        .with_size(Size::XSmall)
                        .label(format!("{} ▾", cur_kind.label()))
                        .dropdown_menu(move |menu, _, _| {
                            let w1 = app_weak.clone();
                            let w2 = app_weak.clone();
                            let w3 = app_weak.clone();
                            menu.item(
                                PopupMenuItem::new("命令检查 (编译/单测/Lint)")
                                    .checked(cur_kind == FlowCheckKind::Command)
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = w1.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.check_new_kind = FlowCheckKind::Command;
                                                cx.notify();
                                            });
                                        }
                                    }),
                            )
                            .item(
                                PopupMenuItem::new("等待门禁")
                                    .checked(cur_kind == FlowCheckKind::WaitGate)
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = w2.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.check_new_kind = FlowCheckKind::WaitGate;
                                                cx.notify();
                                            });
                                        }
                                    }),
                            )
                            .item(
                                PopupMenuItem::new("人工验收")
                                    .checked(cur_kind == FlowCheckKind::Manual)
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = w3.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.check_new_kind = FlowCheckKind::Manual;
                                                cx.notify();
                                            });
                                        }
                                    }),
                            )
                        }),
                )
                .when(!repo_names.is_empty(), |el| {
                    let w_repo = cx.weak_entity();
                    let rnames = repo_names.to_vec();
                    let rlbl = cur_repo.clone().unwrap_or_else(|| "工作区根".to_string());
                    el.child(
                        Button::new("drawer-check-repo-picker")
                            .secondary()
                            .with_size(Size::XSmall)
                            .label(format!("{rlbl} ▾"))
                            .dropdown_menu(move |mut menu, _, _| {
                                let w0 = w_repo.clone();
                                menu = menu.item(
                                    PopupMenuItem::new("工作区根")
                                        .checked(cur_repo.is_none())
                                        .on_click(move |_, _, cx| {
                                            if let Some(ent) = w0.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    this.check_new_repo = None;
                                                    cx.notify();
                                                });
                                            }
                                        }),
                                );
                                for rn in &rnames {
                                    let rn_c = rn.clone();
                                    let w = w_repo.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(rn.clone())
                                            .checked(cur_repo.as_deref() == Some(rn.as_str()))
                                            .on_click(move |_, _, cx| {
                                                if let Some(ent) = w.upgrade() {
                                                    ent.update(cx, |this, cx| {
                                                        this.check_new_repo = Some(rn_c.clone());
                                                        cx.notify();
                                                    });
                                                }
                                            }),
                                    );
                                }
                                menu
                            }),
                    )
                })
                .child(
                    Button::new("drawer-check-openspec-val")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::FileCheck)
                        .label(if is_validating { "校验中..." } else { "规范校验" })
                        .disabled(is_validating)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !is_validating {
                                this.validate_openspec_action(cx);
                            }
                        })),
                ),
        )
        .child(
            h_flex()
                .gap_1p5()
                .items_center()
                .child(div().flex_1().min_w(px(0.)).child(Input::new(&app.check_new_name_input).small()))
                .child(
                    Button::new("drawer-check-add-btn")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Plus)
                        .label("添加检查项")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.board_add_check_from_ui(window, cx);
                        })),
                ),
        )
        .when(cur_kind == FlowCheckKind::Command, |el| {
            el.child(Input::new(&app.check_new_cmd_input).small())
        });

    box_col = box_col.child(add_bar);

    let mut list = v_flex().p_2p5().gap_2();
    if let Some(vs) = val_state.as_ref()
        && !vs.ok
        && !vs.report.trim().is_empty()
    {
        list = list.child(
            v_flex()
                .p_2()
                .gap_1()
                .rounded(px(ui_tokens::RADIUS_SM))
                .border_1()
                .border_color(tokens.danger.border)
                .bg(tokens.danger.bg)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.danger.fg)
                        .child("规范校验未通过"),
                )
                .child(
                    div()
                        .id("drawer-validate-err-scroll")
                        .max_h(px(100.))
                        .overflow_y_scroll()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.foreground)
                        .child(vs.report.clone()),
                ),
        );
    }

    if checks.is_empty() {
        list = list.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("暂无检查项；可按需添加编译/单测命令（如 cargo check / cargo test）、等待门禁或人工验收项。"),
        );
    } else {
        for ck in checks {
            list = list.child(render_check_item_card(app, ck, tokens, theme, cx));
        }
    }

    box_col
        .child(
            v_flex()
                .id("drawer-checks-list-scroll")
                .max_h(px(260.))
                .overflow_y_scroll()
                .child(list),
        )
        .into_any_element()
}

fn render_check_item_card(
    app: &ArbiterApp,
    ck: &FlowCheckItem,
    tokens: &UiTokens,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let cid_run = ck.id.clone();
    let cid_pass = ck.id.clone();
    let cid_fail = ck.id.clone();
    let cid_fix = ck.id.clone();
    let cid_del = ck.id.clone();
    let ck_run = ck.clone();
    let is_running = app.running_check_ids.contains(&ck.id);
    let tone = match ck.status {
        FlowCheckStatus::Passed => &tokens.success,
        FlowCheckStatus::Failed => &tokens.danger,
        FlowCheckStatus::Running => &tokens.info,
        FlowCheckStatus::Stale => &tokens.warning,
        FlowCheckStatus::Pending => &tokens.info,
    };
    let dot_color = match ck.status {
        FlowCheckStatus::Pending => theme.muted_foreground,
        _ => tone.fg,
    };

    let mut card = v_flex()
        .p_2()
        .gap_1()
        .rounded(px(ui_tokens::RADIUS_MD))
        .border_1()
        .border_color(if ck.status == FlowCheckStatus::Failed {
            tokens.danger.border
        } else {
            tokens.border_default
        })
        .bg(theme.background)
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_1p5()
                .flex_wrap()
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.))
                        .child(div().w(px(7.)).h(px(7.)).rounded_full().bg(dot_color))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tokens.text_primary)
                                .truncate()
                                .child(format!("[{}] {}", ck.id, ck.name)),
                        ),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            div()
                                .px_1()
                                .rounded(px(ui_tokens::RADIUS_SM))
                                .bg(theme.secondary)
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(ck.kind.label()),
                        )
                        .when_some(ck.repo_name.clone(), |el, rn| {
                            el.child(
                                div()
                                    .px_1()
                                    .rounded(px(ui_tokens::RADIUS_SM))
                                    .bg(tokens.accent_soft)
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(theme.primary)
                                    .child(rn),
                            )
                        })
                        .child(if ck.status == FlowCheckStatus::Pending {
                            div()
                                .px_1p5()
                                .py(px(1.))
                                .rounded(px(ui_tokens::RADIUS_SM))
                                .bg(theme.secondary)
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(ck.status.label())
                        } else {
                            ui_tokens::status_pill(ck.status.label(), tone)
                        }),
                ),
        )
        .child(
            h_flex()
                .gap_1()
                .items_center()
                .justify_end()
                .flex_wrap()
                .when(ck.kind == FlowCheckKind::Command, |el| {
                    el.child(
                        Button::new(SharedString::from(format!("drawer-ck-run-{cid_run}")))
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Play)
                            .label(if is_running { "运行中" } else { "运行" })
                            .disabled(is_running)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !is_running {
                                    this.board_run_command_check(ck_run.clone(), cx);
                                }
                            })),
                    )
                })
                .when(ck.kind != FlowCheckKind::Command, |el| {
                    el.child(
                        Button::new(SharedString::from(format!("drawer-ck-pass-{cid_pass}")))
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Check)
                            .label("确认放行")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.board_toggle_manual_check(cid_pass.clone(), true, cx);
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("drawer-ck-fail-{cid_fail}")))
                            .secondary()
                            .with_size(Size::XSmall)
                            .label("标记阻断")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.board_toggle_manual_check(cid_fail.clone(), false, cx);
                            })),
                    )
                })
                .when(ck.status == FlowCheckStatus::Failed, |el| {
                    el.child(
                        Button::new(SharedString::from(format!("drawer-ck-fix-{cid_fix}")))
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Sparkles)
                            .label("派给实现修复")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.board_dispatch_check_fix(cid_fix.clone(), window, cx);
                            })),
                    )
                })
                .child(
                    Button::new(SharedString::from(format!("drawer-ck-del-{cid_del}")))
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Trash)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.board_remove_check(cid_del.clone(), cx);
                        })),
                ),
        );

    if !ck.command.is_empty() {
        card = card.child(
            div()
                .font_family("Menlo")
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("$ {}", ck.command)),
        );
    }
    if !ck.output_tail.trim().is_empty() {
        card = card.child(
            div()
                .p_1p5()
                .rounded(px(ui_tokens::RADIUS_SM))
                .bg(tokens.surface_elevated)
                .border_1()
                .border_color(tokens.border_subtle)
                .font_family("Menlo")
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(ck.output_tail.clone()),
        );
    }

    card.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_deliver_repo_card(
    app: &mut ArbiterApp,
    ws_id: WorkspaceId,
    is_worktree: bool,
    scope: DeliverScope,
    collab_mode: SpecCollabMode,
    spec_root: Option<&Path>,
    fallback_slug: &str,
    archive_irreversible: bool,
    repo: &DeliverRepoSummary,
    tokens: &UiTokens,
    theme: &Theme,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let busy_this = app.busy_git_repos.contains(&repo.repo_name);
    let repo_check_key = repo.repo_path.to_string_lossy().to_string();
    let allow_shared_overall = app.workspace_allows_shared_overall_design(ws_id);
    let has_unpushed = repo.ahead > 0 || repo.unpushed_fallback > 0;
    let unpushed_total = repo.ahead.max(repo.unpushed_fallback);
    let is_local_spec_root = is_local_spec_root_repo(collab_mode, repo, spec_root);
    let has_remote = repo_has_remote_for_deliver(app, collab_mode, repo, spec_root);
    let local_commit_blocked =
        collab_mode == SpecCollabMode::LocalDir && (scope == DeliverScope::Requirement || is_local_spec_root);
    let repo_batch_blocked = local_commit_blocked || (!has_remote && repo.dirty_cnt == 0);
    let repo_checked = !repo_batch_blocked
        && app
            .deliver_repo_checked
            .get(&(ws_id, repo_check_key.clone()))
            .copied()
            .unwrap_or(false);
    let repo_check_key_click = repo_check_key.clone();

    let role_tag = if repo.is_spec_hub {
        Some("总仓")
    } else if is_worktree {
        Some("业务仓")
    } else {
        None
    };

    let mut header_badges = h_flex().gap_1().items_center().flex_wrap();
    if repo.dirty_cnt > 0 {
        header_badges = header_badges.child(ui_tokens::status_pill(
            format!("未提交 {}", repo.dirty_cnt),
            &tokens.warning,
        ));
    }
    if repo.ahead > 0 {
        header_badges = header_badges.child(ui_tokens::status_pill(
            format!("待推送 ↑{}", repo.ahead),
            &tokens.info,
        ));
    } else if repo.unpushed_fallback > 0 {
        header_badges = header_badges.child(ui_tokens::status_pill(
            format!("待推送 {}", repo.unpushed_fallback),
            &tokens.info,
        ));
    }
    if repo.behind > 0 {
        let rn_pull = repo.repo_name.clone();
        header_badges = header_badges
            .child(ui_tokens::status_pill(
                format!("落后 ↓{}", repo.behind),
                &tokens.warning,
            ))
            .child(
                Button::new(SharedString::from(format!("drawer-pull-{}", repo.repo_name)))
                    .secondary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::ArrowDownToLine)
                    .label("拉取")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pull_workspace_repos(Some(rn_pull.clone()), cx);
                    })),
            );
    }
    if repo.dirty_cnt == 0 && !has_unpushed && repo.behind == 0 {
        header_badges = header_badges.child(ui_tokens::status_pill("已同步", &tokens.success));
    }

    let mut card = v_flex()
        .w_full()
        .p_2p5()
        .gap_2()
        .rounded(px(ui_tokens::RADIUS_LG))
        .border_1()
        .border_color(if repo.recommended_for_scope {
            tokens.info.border
        } else {
            tokens.border_default
        })
        .bg(tokens.surface_elevated)
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_1p5()
                .flex_wrap()
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .flex_wrap()
                        .child({
                            let dirty_zero = repo.dirty_cnt == 0;
                            let mut check_btn = div()
                                .id(SharedString::from(format!(
                                    "drawer-repo-check-{}",
                                    repo.repo_name
                                )))
                                .flex_shrink_0()
                                .tooltip(move |window, cx| {
                                    Tooltip::new(if local_commit_blocked {
                                        "当前本地目录模式/总仓作用域禁用批量提交推送"
                                    } else if !has_remote && dirty_zero {
                                        "当前仓库未配置远端且无待提交文件，不可参与批量交付"
                                    } else {
                                        "勾选后参与「一键提交并推送全部选中仓库」"
                                    })
                                    .build(window, cx)
                                })
                                .child(render_modern_checkbox(repo_checked, theme));
                            if !repo_batch_blocked {
                                check_btn = check_btn
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let cur = this
                                            .deliver_repo_checked
                                            .get(&(ws_id, repo_check_key_click.clone()))
                                            .copied()
                                            .unwrap_or(false);
                                        this.deliver_repo_checked.insert(
                                            (ws_id, repo_check_key_click.clone()),
                                            !cur,
                                        );
                                        cx.notify();
                                    }));
                            } else {
                                check_btn = check_btn.opacity(0.45);
                            }
                            check_btn
                        })
                        .child(
                            Icon::new(if repo.is_spec_hub {
                                LucideIcon::BookOpen
                            } else {
                                LucideIcon::FolderGit2
                            })
                            .size(px(14.))
                            .text_color(ui_tokens::accent_primary(theme)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tokens.text_primary)
                                .child(repo.repo_name.clone()),
                        )
                        .when_some(role_tag, |el, tag| {
                            el.child(
                                div()
                                    .px_1()
                                    .py(px(1.))
                                    .rounded(px(ui_tokens::RADIUS_SM))
                                    .bg(theme.secondary)
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(tag),
                            )
                        })
                        .child(
                            div()
                                .px_1p5()
                                .py(px(1.))
                                .rounded(px(ui_tokens::RADIUS_SM))
                                .bg(theme.secondary)
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(repo.branch.clone()),
                        ),
                )
                .child(header_badges),
        );

    if repo.is_main_direct_spec_hub {
        let hint = if scope == DeliverScope::All {
            "直连主干隔离保护：仅允许勾选当前变更目录内文件，其余文件已置灰锁定。"
        } else if scope == DeliverScope::Design {
            if allow_shared_overall {
                "设计阶段仅允许勾选当前变更共享 overall-design.md，proposal.md 已锁定只读。"
            } else {
                "设计阶段不允许修改总仓方案文件（仅多有效业务仓共享 overall-design.md 例外），proposal.md 已锁定只读。"
            }
        } else {
            "直连主干隔离保护：仅允许勾选当前变更目录 proposal.md / .openspec.yaml，提交前若落后自动快进拉取。"
        };
        card = card.child(
            div()
                .p_2()
                .rounded(px(ui_tokens::RADIUS_SM))
                .border_1()
                .border_color(tokens.warning.border)
                .bg(tokens.warning.bg)
                .text_xs()
                .text_color(tokens.warning.fg)
                .child(hint),
        );
    }

    if repo.dirty_cnt > 0 {
        let change_dir = repo
            .spec_change_dir_name
            .as_deref()
            .unwrap_or(fallback_slug);
        let dirty_files: Vec<String> = repo.changed_files.iter().take(repo.dirty_cnt).cloned().collect();
        let selectable_files: Vec<String> = dirty_files
            .iter()
            .filter(|f| {
                !repo.is_main_direct_spec_hub
                    || match_file_for_deliver_scope_with_shared_overall(
                        f,
                        scope,
                        change_dir,
                        true,
                        allow_shared_overall,
                    )
            })
            .cloned()
            .collect();
        let scope_matched_files: Vec<String> = dirty_files
            .iter()
            .filter(|f| {
                match_file_for_deliver_scope_with_shared_overall(
                    f,
                    scope,
                    change_dir,
                    repo.is_main_direct_spec_hub,
                    allow_shared_overall,
                )
            })
            .cloned()
            .collect();

        let repo_key = repo.repo_path.to_string_lossy().to_string();
        let selected_set: HashSet<String> = app
            .deliver_selected_files
            .get(&repo_key)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|f| selectable_files.contains(f))
            .collect();
        let selected_files_vec: Vec<String> = selectable_files
            .iter()
            .filter(|f| selected_set.contains(*f))
            .cloned()
            .collect();
        let selected_cnt = selected_files_vec.len();
        let all_selected = !selectable_files.is_empty() && selected_cnt == selectable_files.len();

        let rname_all = repo.repo_name.clone();
        let rp_all = repo.repo_path.clone();
        let selectable_for_all = selectable_files.clone();
        let rname_reselect = repo.repo_name.clone();
        let rp_reselect = repo.repo_path.clone();
        let scope_files_for_reselect = scope_matched_files.clone();

        card = card.child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_1p5()
                .flex_wrap()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("已选 {selected_cnt}/{} 文件", dirty_files.len())),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            Button::new(SharedString::from(format!(
                                "drawer-repo-all-{}",
                                repo.repo_name
                            )))
                            .ghost()
                            .with_size(Size::XSmall)
                            .label(if all_selected { "取消全选" } else { "全选" })
                            .disabled(selectable_files.is_empty())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if all_selected {
                                    USER_CLEARED_FILES_WS.with(|set| {
                                        set.borrow_mut().insert(ws_id);
                                    });
                                } else {
                                    USER_CLEARED_FILES_WS.with(|set| {
                                        set.borrow_mut().remove(&ws_id);
                                    });
                                }
                                this.set_deliver_repo_all_files_selected(
                                    &rp_all,
                                    &selectable_for_all,
                                    !all_selected,
                                    cx,
                                );
                                if this.commit_ai_enabled && !archive_irreversible {
                                    let selected = this.deliver_selected_files_for_repo(&rp_all);
                                    if !selected.is_empty() {
                                        mark_ai_auto_triggered(
                                            ws_id,
                                            &rname_all,
                                            scope,
                                            &selected,
                                        );
                                        this.trigger_ai_commit_message(
                                            ws_id,
                                            CommitAiSurface::Deliver,
                                            rname_all.clone(),
                                            rp_all.clone(),
                                            selected,
                                            Some(scope),
                                            false,
                                            Some(window.window_handle()),
                                            cx,
                                        );
                                    }
                                }
                            })),
                        )
                        .when(
                            scope != DeliverScope::All && !repo.is_main_direct_spec_hub,
                            |el| {
                                el.child(
                                    Button::new(SharedString::from(format!(
                                        "drawer-repo-rescope-{}",
                                        repo.repo_name
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .label("按作用域重选")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        USER_CLEARED_FILES_WS.with(|set| {
                                            set.borrow_mut().remove(&ws_id);
                                        });
                                        this.set_deliver_repo_all_files_selected(
                                            &rp_reselect,
                                            &scope_files_for_reselect,
                                            !scope_files_for_reselect.is_empty(),
                                            cx,
                                        );
                                        if this.commit_ai_enabled && !archive_irreversible {
                                            let selected =
                                                this.deliver_selected_files_for_repo(&rp_reselect);
                                            if !selected.is_empty() {
                                                mark_ai_auto_triggered(
                                                    ws_id,
                                                    &rname_reselect,
                                                    scope,
                                                    &selected,
                                                );
                                                this.trigger_ai_commit_message(
                                                    ws_id,
                                                    CommitAiSurface::Deliver,
                                                    rname_reselect.clone(),
                                                    rp_reselect.clone(),
                                                    selected,
                                                    Some(scope),
                                                    false,
                                                    Some(window.window_handle()),
                                                    cx,
                                                );
                                            }
                                        }
                                    })),
                                )
                            },
                        ),
                ),
        );

        let mut files_col = v_flex()
            .id(SharedString::from(format!("drawer-files-{}", repo.repo_name)))
            .max_h(px(240.))
            .overflow_y_scroll()
            .gap_0p5()
            .p_1()
            .rounded(px(ui_tokens::RADIUS_SM))
            .border_1()
            .border_color(tokens.border_subtle)
            .bg(theme.background);

        for (fidx, rel_path) in dirty_files.iter().enumerate() {
            let allowed = !repo.is_main_direct_spec_hub
                || match_file_for_deliver_scope_with_shared_overall(
                    rel_path,
                    scope,
                    change_dir,
                    true,
                    allow_shared_overall,
                );
            let checked = allowed && selected_set.contains(rel_path);
            let rname_toggle = repo.repo_name.clone();
            let rp_toggle = repo.repo_path.clone();
            let rel_toggle = rel_path.clone();
            let rn_diff = repo.repo_name.clone();
            let rp_diff = repo.repo_path.clone();
            let rel_diff = rel_path.clone();
            let tip_text = rel_path.clone();

            let chk = if allowed {
                div()
                    .id(SharedString::from(format!(
                        "drawer-fchk-{}-{fidx}",
                        repo.repo_name
                    )))
                    .flex_shrink_0()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.toggle_deliver_file_selected(&rp_toggle, &rel_toggle, cx);
                        if this.deliver_selected_files.values().all(|s| s.is_empty()) {
                            USER_CLEARED_FILES_WS.with(|set| {
                                set.borrow_mut().insert(ws_id);
                            });
                        } else {
                            USER_CLEARED_FILES_WS.with(|set| {
                                set.borrow_mut().remove(&ws_id);
                            });
                        }
                        if this.commit_ai_enabled && !archive_irreversible {
                            let selected = this.deliver_selected_files_for_repo(&rp_toggle);
                            if !selected.is_empty() {
                                mark_ai_auto_triggered(
                                    ws_id,
                                    &rname_toggle,
                                    scope,
                                    &selected,
                                );
                                this.trigger_ai_commit_message(
                                    ws_id,
                                    CommitAiSurface::Deliver,
                                    rname_toggle.clone(),
                                    rp_toggle.clone(),
                                    selected,
                                    Some(scope),
                                    false,
                                    Some(window.window_handle()),
                                    cx,
                                );
                            }
                        }
                    }))
                    .child(render_modern_checkbox(checked, theme))
            } else {
                div()
                    .id(SharedString::from(format!(
                        "drawer-fchk-dis-{}-{fidx}",
                        repo.repo_name
                    )))
                    .flex_shrink_0()
                    .opacity(0.42)
                    .tooltip(|window, cx| {
                        Tooltip::new("直连主干隔离保护：非当前变更目录文件不可勾选").build(window, cx)
                    })
                    .child(render_modern_checkbox(false, theme))
            };

            let name_row = h_flex()
                .id(SharedString::from(format!(
                    "drawer-fdiff-{}-{fidx}",
                    repo.repo_name
                )))
                .flex_1()
                .min_w(px(0.))
                .gap_1()
                .items_center()
                .cursor_pointer()
                .tooltip(move |window, cx| Tooltip::new(tip_text.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.code_sub_mode = CodeSubMode::Changes;
                    this.switch_main_tab(MainTab::Diff, false, cx);
                    this.open_diff_file(rn_diff.clone(), rp_diff.clone(), rel_diff.clone(), cx);
                    cx.notify();
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(if allowed {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        })
                        .child(rel_path.clone()),
                )
                .child(
                    Icon::new(LucideIcon::FileDiff)
                        .size(px(12.))
                        .text_color(theme.muted_foreground),
                );

            files_col = files_col.child(
                h_flex()
                    .w_full()
                    .px_1()
                    .py(px(3.))
                    .gap_1p5()
                    .items_center()
                    .rounded(px(ui_tokens::RADIUS_SM))
                    .opacity(if allowed { 1.0 } else { 0.55 })
                    .hover(move |s| s.bg(tokens.row_hover))
                    .child(chk)
                    .child(name_row),
            );
        }
        card = card.child(files_col);

        let input = app.ensure_deliver_commit_input(&repo.repo_name, window, cx);
        let ai_key = (ws_id, CommitAiSurface::Deliver, repo.repo_name.clone());
        let is_generating =
            app.is_ai_commit_generating(ws_id, CommitAiSurface::Deliver, &repo.repo_name);
        let input_rev = app.deliver_input_revisions.get(&ai_key).copied().unwrap_or(0);
        let cur_val = input.read(cx).value().to_string();
        let mut sorted_sel = selected_files_vec.clone();
        sorted_sel.sort_unstable();
        let sig = (scope, sorted_sel);
        let sig_changed = LAST_AUTO_DRAFT_SIG.with(|map| {
            let mut m = map.borrow_mut();
            if m.get(&(ws_id, repo.repo_name.clone())) == Some(&sig) {
                false
            } else {
                m.insert((ws_id, repo.repo_name.clone()), sig);
                true
            }
        });
        let mech_draft = app.default_commit_draft_with_selected(
            ws_id,
            Some(scope),
            &repo.repo_name,
            &selected_files_vec,
        );
        if !is_generating
            && input_rev == 0
            && !selected_files_vec.is_empty()
            && (cur_val.trim().is_empty() || (!app.commit_ai_enabled && sig_changed))
        {
            if mech_draft != cur_val {
                app.set_commit_input_programmatic(ai_key.clone(), &input, &mech_draft, window, cx);
            }
        }
        if app.commit_ai_enabled
            && !archive_irreversible
            && !is_generating
            && input_rev == 0
            && !selected_files_vec.is_empty()
            && mark_ai_auto_triggered(ws_id, &repo.repo_name, scope, &selected_files_vec)
        {
            app.trigger_ai_commit_message(
                ws_id,
                CommitAiSurface::Deliver,
                repo.repo_name.clone(),
                repo.repo_path.clone(),
                selected_files_vec.clone(),
                Some(scope),
                false,
                Some(window.window_handle()),
                cx,
            );
        }
        let inline_ai_status = app
            .commit_ai_inline_status(ws_id, CommitAiSurface::Deliver, &repo.repo_name)
            .or_else(|| {
                is_generating.then_some(CommitAiInlineStatus::Generating)
            });

        let rname_gen = repo.repo_name.clone();
        let rpath_gen = repo.repo_path.clone();
        let selected_for_gen = selected_files_vec.clone();
        let rpath_submit = repo.repo_path.clone();
        let selected_for_submit = selected_files_vec.clone();
        let input_for_submit = input.clone();
        let submit_disabled = busy_this || local_commit_blocked || selected_files_vec.is_empty();
        let submit_label = if busy_this {
            "处理中...".to_string()
        } else if local_commit_blocked {
            "本地模式禁用".to_string()
        } else if has_remote {
            format!("提交并推送 ({selected_cnt})")
        } else {
            format!("提交选中文件 ({selected_cnt})")
        };
        let rn_branch = repo.repo_name.clone();

        card = card
            .child(
                Input::new(&input)
                    .small()
                    .suffix(
                        Button::new(SharedString::from(format!(
                            "drawer-gen-msg-{}",
                            repo.repo_name
                        )))
                        .ghost()
                        .with_size(Size::XSmall)
                        .label(if is_generating { "···" } else { "✨" })
                        .disabled(is_generating || archive_irreversible)
                        .tooltip(if archive_irreversible {
                            "已执行归档，不再生成提交说明"
                        } else if is_generating {
                            "正在生成提交说明..."
                        } else {
                            "基于选中改动生成提交说明"
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if archive_irreversible
                                || this.is_ai_commit_generating(
                                    ws_id,
                                    CommitAiSurface::Deliver,
                                    &rname_gen,
                                )
                            {
                                return;
                            }
                            this.trigger_ai_commit_message(
                                ws_id,
                                CommitAiSurface::Deliver,
                                rname_gen.clone(),
                                rpath_gen.clone(),
                                selected_for_gen.clone(),
                                Some(scope),
                                true,
                                Some(window.window_handle()),
                                cx,
                            );
                        })),
                    ),
            )
            .when_some(
                render_commit_ai_inline_status(inline_ai_status, theme),
                |el, status| el.child(status),
            )
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new(SharedString::from(format!(
                            "drawer-branch-ops-{}",
                            repo.repo_name
                        )))
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::GitBranch)
                        .label("分支")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_git_ops_modal(Some(rn_branch.clone()), cx);
                        })),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "drawer-submit-{}",
                            repo.repo_name
                        )))
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(if has_remote {
                            LucideIcon::ArrowUpFromLine
                        } else {
                            LucideIcon::GitCommitHorizontal
                        })
                        .label(submit_label)
                        .disabled(submit_disabled)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if submit_disabled || selected_for_submit.is_empty() {
                                return;
                            }
                            let msg = input_for_submit.read(cx).value().trim().to_string();
                            this.deliver_repo_with_selection(
                                rpath_submit.clone(),
                                msg,
                                selected_for_submit.clone(),
                                has_remote,
                                scope,
                                cx,
                            );
                        })),
                    ),
            );
    } else if has_unpushed {
        // 纯推送识别：dirty_cnt == 0 && (ahead > 0 || unpushed_fallback > 0)，不展示空文件勾选提交
        let rpath_push = repo.repo_path.clone();
        let push_disabled = busy_this || !has_remote || local_commit_blocked;

        if !repo.changed_files.is_empty() {
            let mut unpushed_col = v_flex()
                .gap_0p5()
                .p_1()
                .rounded(px(ui_tokens::RADIUS_SM))
                .border_1()
                .border_color(tokens.border_subtle)
                .bg(theme.background);
            for (uidx, rel_path) in repo.changed_files.iter().take(6).enumerate() {
                let rn_diff = repo.repo_name.clone();
                let rp_diff = repo.repo_path.clone();
                let rel_diff = rel_path.clone();
                unpushed_col = unpushed_col.child(
                    h_flex()
                        .id(SharedString::from(format!(
                            "drawer-unpushed-{}-{uidx}",
                            repo.repo_name
                        )))
                        .px_1()
                        .py(px(2.))
                        .gap_1()
                        .items_center()
                        .rounded(px(ui_tokens::RADIUS_SM))
                        .cursor_pointer()
                        .hover(move |s| s.bg(tokens.row_hover))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.code_sub_mode = CodeSubMode::Changes;
                            this.switch_main_tab(MainTab::Diff, false, cx);
                            this.open_unpushed_file_diff(
                                rn_diff.clone(),
                                rp_diff.clone(),
                                rel_diff.clone(),
                                cx,
                            );
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(rel_path.clone()),
                        )
                        .child(
                            Icon::new(LucideIcon::FileDiff)
                                .size(px(12.))
                                .text_color(theme.muted_foreground),
                        ),
                );
            }
            card = card.child(unpushed_col);
        }

        card = card.child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("已有本地提交待推送（{unpushed_total}）")),
                )
                .child(
                    Button::new(SharedString::from(format!(
                        "drawer-push-only-{}",
                        repo.repo_name
                    )))
                    .primary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::ArrowUpFromLine)
                    .label(if busy_this { "推送中..." } else { "仅推送" })
                    .disabled(push_disabled)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !push_disabled {
                            this.deliver_repo_with_selection(
                                rpath_push.clone(),
                                String::new(),
                                Vec::new(),
                                true,
                                scope,
                                cx,
                            );
                        }
                    })),
                ),
        );
    }

    card.into_any_element()
}

fn render_delivery_timeline_fold(
    deliveries: &[arbiter_swarm::DeliveryRecord],
    tokens: &UiTokens,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let expanded = TIMELINE_EXPANDED.with(|c| c.get());
    let total = deliveries.len();

    let header = h_flex()
        .id("drawer-timeline-toggle")
        .px_2p5()
        .py_2()
        .justify_between()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .on_click(cx.listener(|_, _, _, cx| {
            TIMELINE_EXPANDED.with(|c| c.set(!c.get()));
            cx.notify();
        }))
        .child(
            h_flex()
                .gap_1p5()
                .items_center()
                .child(
                    Icon::new(if expanded {
                        LucideIcon::ChevronDown
                    } else {
                        LucideIcon::ChevronRight
                    })
                    .size(px(14.))
                    .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.text_primary)
                        .child(format!("交付记录 ({total})")),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if expanded { "收起" } else { "展开" }),
        );

    let box_col = v_flex()
        .rounded(px(ui_tokens::RADIUS_LG))
        .border_1()
        .border_color(tokens.border_default)
        .bg(tokens.surface_elevated)
        .child(header);

    if !expanded {
        return box_col.into_any_element();
    }

    let mut list = v_flex()
        .px_2p5()
        .pb_2p5()
        .pt_1p5()
        .gap_1p5()
        .border_t_1()
        .border_color(tokens.border_subtle);

    if deliveries.is_empty() {
        list = list.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("暂无交付记录"),
        );
    } else {
        for rec in deliveries.iter().rev() {
            let subject = if rec.commit_subject.trim().is_empty() {
                "阶段交付".to_string()
            } else {
                rec.commit_subject.clone()
            };
            list = list.child(
                v_flex()
                    .p_2()
                    .gap_1()
                    .rounded(px(ui_tokens::RADIUS_SM))
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .bg(theme.background)
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_1p5()
                            .flex_wrap()
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(ui_tokens::status_pill(
                                        scope_flow_label(&rec.scope).to_string(),
                                        &tokens.info,
                                    ))
                                    .when_some(rec.commit_sha.clone(), |el, sha| {
                                        el.child(
                                            div()
                                                .px_1()
                                                .rounded(px(ui_tokens::RADIUS_SM))
                                                .bg(theme.secondary)
                                                .font_family("Menlo")
                                                .text_xs()
                                                .text_color(theme.foreground)
                                                .child(sha),
                                        )
                                    }),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(ui_tokens::status_pill(
                                        if rec.pushed { "已推送" } else { "本地提交" },
                                        if rec.pushed {
                                            &tokens.success
                                        } else {
                                            &tokens.warning
                                        },
                                    ))
                                    .child(
                                        div()
                                            .font_family("Menlo")
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(format_delivery_ts(rec.timestamp)),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(tokens.text_primary)
                            .child(subject),
                    )
                    .child(
                        div()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{} · {} · {} 文件",
                                rec.repo_name,
                                if rec.branch.is_empty() { "-" } else { &rec.branch },
                                rec.files.len()
                            )),
                    ),
            );
        }
    }

    box_col.child(list).into_any_element()
}

fn trigger_load_archive_branch_catalog(
    repo_path: PathBuf,
    app_weak: gpui::WeakEntity<ArbiterApp>,
    popover_slot: std::rc::Rc<RefCell<Option<gpui::WeakEntity<PopoverState>>>>,
    cx: &mut Context<ArbiterApp>,
) {
    let already_loading = ARCHIVE_BRANCH_LOADING.with(|s| !s.borrow_mut().insert(repo_path.clone()));
    if already_loading {
        return;
    }
    cx.spawn(async move |_, cx| {
        let p_scan = repo_path.clone();
        let res = cx
            .background_executor()
            .spawn(async move { arbiter_git::list_repo_branches_all(&p_scan) })
            .await;
        ARCHIVE_BRANCH_LOADING.with(|s| {
            s.borrow_mut().remove(&repo_path);
        });
        if let Ok(catalog) = res {
            ARCHIVE_BRANCH_CATALOGS.with(|m| {
                m.borrow_mut().insert(repo_path, catalog);
            });
        }
        let _ = cx.update(|cx| {
            if let Some(pop) = popover_slot.borrow().as_ref().and_then(|w| w.upgrade()) {
                pop.update(cx, |_, cx| cx.notify());
            }
            if let Some(ent) = app_weak.upgrade() {
                ent.update(cx, |_, cx| cx.notify());
            }
        });
    })
    .detach();
}

fn parse_archive_target_input(
    raw: &str,
    catalog: Option<&RepoBranchCatalog>,
) -> Option<(Option<BaseRefOrigin>, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(short) = trimmed.strip_prefix("refs/heads/") {
        let s = short.trim();
        return (!s.is_empty()).then(|| (Some(BaseRefOrigin::Local), s.to_string()));
    }
    let mut remotes: Vec<String> = catalog
        .map(|c| c.remotes.clone())
        .unwrap_or_default();
    for fallback in ["origin", "upstream"] {
        if !remotes.iter().any(|r| r == fallback) {
            remotes.push(fallback.to_string());
        }
    }
    remotes.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));

    if let Some(rest) = trimmed.strip_prefix("refs/remotes/") {
        for r in &remotes {
            if let Some(short) = rest.strip_prefix(r.as_str()).and_then(|s| s.strip_prefix('/')) {
                let s = short.trim();
                if !s.is_empty() {
                    return Some((Some(BaseRefOrigin::Remote { remote: r.clone() }), s.to_string()));
                }
            }
        }
        if let Some((r, s)) = rest.split_once('/')
            && !r.trim().is_empty()
            && !s.trim().is_empty()
        {
            return Some((
                Some(BaseRefOrigin::Remote {
                    remote: r.trim().to_string(),
                }),
                s.trim().to_string(),
            ));
        }
    }
    if let Some(short) = trimmed.strip_prefix("local/") {
        let s = short.trim();
        return (!s.is_empty()).then(|| (Some(BaseRefOrigin::Local), s.to_string()));
    }
    for r in &remotes {
        if let Some(short) = trimmed.strip_prefix(r.as_str()).and_then(|s| s.strip_prefix('/')) {
            let s = short.trim();
            if !s.is_empty() {
                return Some((Some(BaseRefOrigin::Remote { remote: r.clone() }), s.to_string()));
            }
        }
    }
    Some((None, trimmed.to_string()))
}

fn infer_effective_origin_from_probe(
    origin: &Option<BaseRefOrigin>,
    branch: &str,
    probe: Option<&ArchiveBaseProbeResult>,
) -> Option<BaseRefOrigin> {
    if let Some(o) = origin {
        return Some(o.clone());
    }
    if branch.starts_with("local/") {
        return Some(BaseRefOrigin::Local);
    }
    if let Some(ArchiveBaseProbeResult::Valid { base_ref, .. }) = probe {
        if base_ref.starts_with("refs/heads/") {
            return Some(BaseRefOrigin::Local);
        }
        if let Some(rest) = base_ref.strip_prefix("refs/remotes/") {
            let rem = if !branch.is_empty() {
                rest.strip_suffix(&format!("/{branch}"))
                    .or_else(|| rest.split('/').next())
            } else {
                rest.split('/').next()
            };
            if let Some(remote) = rem.filter(|r| !r.is_empty()) {
                return Some(BaseRefOrigin::Remote {
                    remote: remote.to_string(),
                });
            }
        }
    }
    None
}

fn format_archive_target_summary(
    origin: &Option<BaseRefOrigin>,
    branch: &str,
    is_overridden: bool,
    source: ArchiveBaseSource,
    probe: Option<&ArchiveBaseProbeResult>,
    is_git_repo: bool,
) -> (String, &'static str, &'static str) {
    let source_label = if is_overridden {
        "手动改选"
    } else {
        source.label()
    };
    if !is_git_repo || matches!(probe, Some(ArchiveBaseProbeResult::NonGitLocal)) {
        return ("本地目录".to_string(), "非 Git 本地归档", source_label);
    }
    let resolved_origin = infer_effective_origin_from_probe(origin, branch, probe);
    let (target_display, mode_label) = match resolved_origin {
        Some(BaseRefOrigin::Local) => {
            let short = branch.strip_prefix("local/").unwrap_or(branch);
            let display = if short.is_empty() {
                "local/<未指定>".to_string()
            } else {
                format!("local/{short}")
            };
            (display, "纯本地分支")
        }
        Some(BaseRefOrigin::Remote { remote }) => {
            let display = if branch.is_empty() {
                format!("{remote}/<未指定>")
            } else {
                format!("{remote}/{branch}")
            };
            let mode = if remote == "origin" {
                "推送 origin 后提 PR/MR"
            } else {
                "Fork 推送 origin 后提上游 PR"
            };
            (display, mode)
        }
        None => (
            if branch.trim().is_empty() {
                "待解析目标分支".to_string()
            } else {
                branch.to_string()
            },
            "待核验分支来源",
        ),
    };
    (target_display, mode_label, source_label)
}

#[allow(clippy::too_many_arguments)]
fn render_archive_base_picker(
    ws_id: WorkspaceId,
    repo_name: String,
    repo_path: PathBuf,
    display_target: String,
    effective_origin: Option<BaseRefOrigin>,
    effective_branch: String,
    is_overridden: bool,
    disabled: bool,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let win_id = window.window_handle().window_id();
    let picker_key = (win_id, format!("{ws_id}:{repo_name}"));
    let popover_id = SharedString::from(format!("drawer-archive-base-picker-{repo_name}"));
    let app_weak = cx.weak_entity();

    let (search_input, popover_slot, target_repo_slot) = ARCHIVE_BASE_PICKERS.with(|cell| {
        let mut map = cell.borrow_mut();
        if let Some(existing) = map.get(&picker_key) {
            *existing.target_repo.borrow_mut() = (repo_name.clone(), repo_path.clone());
            return (
                existing.search_input.clone(),
                existing.active_popover.clone(),
                existing.target_repo.clone(),
            );
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("过滤或输入 remote/branch、local/branch...")
        });
        let popover_slot: std::rc::Rc<RefCell<Option<gpui::WeakEntity<PopoverState>>>> =
            std::rc::Rc::new(RefCell::new(None));
        let target_repo = std::rc::Rc::new(RefCell::new((repo_name.clone(), repo_path.clone())));
        let popover_cb = popover_slot.clone();
        let target_cb = target_repo.clone();
        cx.subscribe_in(
            &input,
            window,
            move |this: &mut ArbiterApp, input_ent, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    if let Some(pop_weak) = popover_cb.borrow().as_ref().and_then(|w| w.upgrade()) {
                        pop_weak.update(cx, |_, cx| cx.notify());
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    let raw = input_ent.read(cx).value().trim().to_string();
                    if raw.is_empty() {
                        return;
                    }
                    let (rn, rp) = target_cb.borrow().clone();
                    let catalog = ARCHIVE_BRANCH_CATALOGS.with(|c| c.borrow().get(&rp).cloned());
                    if let Some((origin, branch)) = parse_archive_target_input(&raw, catalog.as_ref()) {
                        if let Some(pop_weak) =
                            popover_cb.borrow().as_ref().and_then(|w| w.upgrade())
                        {
                            pop_weak.update(cx, |pop_state, cx| pop_state.dismiss(window, cx));
                        }
                        this.set_archive_repo_target_base(rn, rp, branch, origin, cx);
                        cx.notify();
                    }
                }
                _ => {}
            },
        )
        .detach();
        map.insert(
            picker_key,
            ArchiveBasePickerEntry {
                search_input: input.clone(),
                active_popover: popover_slot.clone(),
                target_repo: target_repo.clone(),
            },
        );
        (input, popover_slot, target_repo)
    });
    let _ = target_repo_slot;

    let search_focus_handle = search_input.read(cx).focus_handle(cx);
    let input_for_open = search_input.clone();
    let weak_for_open = app_weak.clone();
    let rpath_for_open = repo_path.clone();
    let popover_for_open = popover_slot.clone();

    let input_for_content = search_input.clone();
    let weak_for_content = app_weak;
    let rname_for_content = repo_name.clone();
    let rpath_for_content = repo_path;
    let popover_for_content = popover_slot;
    let id_for_content = popover_id.clone();

    let trigger_btn = Button::new(SharedString::from(format!("drawer-archive-base-btn-{repo_name}")))
        .with_size(Size::XSmall)
        .label(format!("{display_target} ▾"))
        .tooltip("点击改选当前仓的归档目标基准分支")
        .disabled(disabled);
    let trigger_btn = if is_overridden {
        trigger_btn.secondary()
    } else {
        trigger_btn.ghost()
    };

    div()
        .id(SharedString::from(format!("drawer-archive-base-wrap-{repo_name}")))
        .flex_shrink_0()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            Popover::new(popover_id)
                .anchor(Anchor::TopRight)
                .p_2()
                .w(px(320.))
                .track_focus(&search_focus_handle)
                .trigger(trigger_btn)
                .on_open_change(move |open, window, cx| {
                    if *open {
                        input_for_open.update(cx, |input, cx| {
                            input.set_value("", window, cx);
                            input.focus(window, cx);
                        });
                        if let Some(ent) = weak_for_open.upgrade() {
                            let rpath_bg = rpath_for_open.clone();
                            let weak_bg = weak_for_open.clone();
                            let pop_bg = popover_for_open.clone();
                            ent.update(cx, |_, cx| {
                                trigger_load_archive_branch_catalog(rpath_bg, weak_bg, pop_bg, cx);
                            });
                        }
                    } else {
                        *popover_for_open.borrow_mut() = None;
                    }
                })
                .content(move |_, _, cx| {
                    *popover_for_content.borrow_mut() = Some(cx.entity().downgrade());
                    let theme = cx.theme().clone();
                    let tokens = UiTokens::from_theme(&theme);
                    let raw_query = input_for_content.read(cx).value().to_string();
                    let trimmed_query = raw_query.trim().to_string();
                    let query_terms: Vec<String> = trimmed_query
                        .split_whitespace()
                        .map(|s| s.to_ascii_lowercase())
                        .collect();
                    let matches_query = |candidate: &str| -> bool {
                        if query_terms.is_empty() {
                            return true;
                        }
                        let lower = candidate.to_ascii_lowercase();
                        query_terms.iter().all(|t| lower.contains(t.as_str()))
                    };

                    let catalog = ARCHIVE_BRANCH_CATALOGS
                        .with(|c| c.borrow().get(&rpath_for_content).cloned());
                    let is_loading = ARCHIVE_BRANCH_LOADING
                        .with(|s| s.borrow().contains(&rpath_for_content));

                    let input_apply = input_for_content.clone();
                    let weak_apply = weak_for_content.clone();
                    let rname_apply = rname_for_content.clone();
                    let rpath_apply = rpath_for_content.clone();
                    let cat_apply = catalog.clone();

                    let search_bar = h_flex()
                        .gap_1()
                        .items_center()
                        .pb_1()
                        .child(div().flex_1().min_w(px(0.)).child(Input::new(&input_for_content).small()))
                        .child(
                            Button::new(SharedString::from(format!("{id_for_content}-apply")))
                                .primary()
                                .with_size(Size::XSmall)
                                .label("应用")
                                .disabled(trimmed_query.is_empty())
                                .on_click(cx.listener(move |state, _, window, cx| {
                                    let raw = input_apply.read(cx).value().trim().to_string();
                                    if let Some((origin, branch)) =
                                        parse_archive_target_input(&raw, cat_apply.as_ref())
                                    {
                                        state.dismiss(window, cx);
                                        if let Some(ent) = weak_apply.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.set_archive_repo_target_base(
                                                    rname_apply.clone(),
                                                    rpath_apply.clone(),
                                                    branch,
                                                    origin,
                                                    cx,
                                                );
                                            });
                                        }
                                    }
                                })),
                        );

                    let mut list_col = v_flex()
                        .id(SharedString::from(format!("{id_for_content}-scroll")))
                        .max_h(px(260.))
                        .overflow_y_scroll()
                        .gap(px(2.));

                    if is_loading && catalog.is_none() {
                        list_col = list_col.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("正在加载全部分支..."),
                        );
                    } else if let Some(cat) = catalog {
                        let mut any_rendered = false;
                        for group in &cat.remote_branches {
                            let prefix = format!("{}/", group.remote);
                            let filtered: Vec<String> = group
                                .branches
                                .iter()
                                .filter_map(|raw| {
                                    let short = raw.strip_prefix(&prefix).unwrap_or(raw.as_str());
                                    let full = format!("{}/{}", group.remote, short);
                                    matches_query(&full).then(|| short.to_string())
                                })
                                .collect();
                            if filtered.is_empty() {
                                continue;
                            }
                            any_rendered = true;
                            let group_hint = if group.remote == "origin" {
                                format!("远端 · {} (推送 origin 提 PR)", group.remote)
                            } else {
                                format!("远端 · {} (Fork 推送 origin 后提上游 PR)", group.remote)
                            };
                            list_col = list_col.child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.muted_foreground)
                                    .child(group_hint),
                            );
                            for (idx, short) in filtered.into_iter().enumerate() {
                                let full_disp = format!("{}/{}", group.remote, short);
                                let is_cur = effective_origin
                                    .as_ref()
                                    .is_some_and(|o| matches!(o, BaseRefOrigin::Remote { remote } if remote == &group.remote))
                                    && effective_branch == short;
                                let weak_pick = weak_for_content.clone();
                                let rname_pick = rname_for_content.clone();
                                let rpath_pick = rpath_for_content.clone();
                                let remote_pick = group.remote.clone();
                                let short_pick = short.clone();
                                let tip_str = full_disp.clone();
                                list_col = list_col.child(
                                    h_flex()
                                        .id(SharedString::from(format!(
                                            "{id_for_content}-rem-{}-{idx}",
                                            group.remote
                                        )))
                                        .h(px(24.))
                                        .flex_shrink_0()
                                        .px_2()
                                        .gap_1p5()
                                        .items_center()
                                        .rounded(px(4.))
                                        .cursor_pointer()
                                        .bg(if is_cur {
                                            tokens.row_active
                                        } else {
                                            theme.transparent
                                        })
                                        .hover(|s| {
                                            if is_cur {
                                                s.bg(tokens.row_active)
                                            } else {
                                                s.bg(tokens.row_hover)
                                            }
                                        })
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(tip_str.clone()).build(window, cx)
                                        })
                                        .child(
                                            div()
                                                .w(px(12.))
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .when(is_cur, |el| {
                                                    el.child(
                                                        Icon::new(LucideIcon::Check)
                                                            .size(px(11.))
                                                            .text_color(theme.primary),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .truncate()
                                                .font_family("Menlo")
                                                .text_xs()
                                                .text_color(if is_cur {
                                                    theme.primary
                                                } else {
                                                    theme.foreground
                                                })
                                                .child(full_disp),
                                        )
                                        .on_click(cx.listener(move |state, _, window, cx| {
                                            state.dismiss(window, cx);
                                            if let Some(ent) = weak_pick.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    this.set_archive_repo_target_base(
                                                        rname_pick.clone(),
                                                        rpath_pick.clone(),
                                                        short_pick.clone(),
                                                        Some(BaseRefOrigin::Remote {
                                                            remote: remote_pick.clone(),
                                                        }),
                                                        cx,
                                                    );
                                                });
                                            }
                                        })),
                                );
                            }
                        }

                        let filtered_locals: Vec<String> = cat
                            .local_branches
                            .iter()
                            .filter(|b| {
                                let label = format!("local/{b}");
                                matches_query(&label) || matches_query(b)
                            })
                            .cloned()
                            .collect();
                        if !filtered_locals.is_empty() {
                            any_rendered = true;
                            list_col = list_col.child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.muted_foreground)
                                    .child("本地分支 · local/<branch> (仅本地合并，不推远端 PR)"),
                            );
                            for (idx, br) in filtered_locals.into_iter().enumerate() {
                                let disp = format!("local/{br}");
                                let is_cur = matches!(effective_origin, Some(BaseRefOrigin::Local))
                                    && effective_branch == br;
                                let weak_pick = weak_for_content.clone();
                                let rname_pick = rname_for_content.clone();
                                let rpath_pick = rpath_for_content.clone();
                                let br_pick = br.clone();
                                let tip_str = disp.clone();
                                list_col = list_col.child(
                                    h_flex()
                                        .id(SharedString::from(format!("{id_for_content}-loc-{idx}")))
                                        .h(px(24.))
                                        .flex_shrink_0()
                                        .px_2()
                                        .gap_1p5()
                                        .items_center()
                                        .rounded(px(4.))
                                        .cursor_pointer()
                                        .bg(if is_cur {
                                            tokens.row_active
                                        } else {
                                            theme.transparent
                                        })
                                        .hover(|s| {
                                            if is_cur {
                                                s.bg(tokens.row_active)
                                            } else {
                                                s.bg(tokens.row_hover)
                                            }
                                        })
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(tip_str.clone()).build(window, cx)
                                        })
                                        .child(
                                            div()
                                                .w(px(12.))
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .when(is_cur, |el| {
                                                    el.child(
                                                        Icon::new(LucideIcon::Check)
                                                            .size(px(11.))
                                                            .text_color(theme.primary),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .truncate()
                                                .font_family("Menlo")
                                                .text_xs()
                                                .text_color(if is_cur {
                                                    theme.primary
                                                } else {
                                                    theme.foreground
                                                })
                                                .child(disp),
                                        )
                                        .on_click(cx.listener(move |state, _, window, cx| {
                                            state.dismiss(window, cx);
                                            if let Some(ent) = weak_pick.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    this.set_archive_repo_target_base(
                                                        rname_pick.clone(),
                                                        rpath_pick.clone(),
                                                        br_pick.clone(),
                                                        Some(BaseRefOrigin::Local),
                                                        cx,
                                                    );
                                                });
                                            }
                                        })),
                                );
                            }
                        }

                        if !any_rendered && trimmed_query.is_empty() {
                            list_col = list_col.child(
                                div()
                                    .px_2()
                                    .py_2()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("暂无可选分支，可直接在上方输入分支名"),
                            );
                        }
                    }

                    v_flex()
                        .gap_1()
                        .child(search_bar)
                        .child(
                            div()
                                .px_1()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("支持 remote/branch、local/branch 或短名（回车应用）"),
                        )
                        .child(list_col)
                }),
        )
        .into_any_element()
}

fn archive_spec_sync_summary(message: &str) -> Option<String> {
    let mut synced = 0;
    let mut archived = false;
    for line in message.lines().map(str::trim) {
        if line.starts_with("Skipping spec updates") {
            return Some("跳过规范同步".into());
        }
        if line == "Specs already in sync; no files changed." {
            return Some("规范已同步".into());
        }
        if (line.starts_with("Applying changes to ") && line.ends_with("/spec.md:"))
            || (line.starts_with("Retiring ")
                && line.ends_with("/spec.md: all requirements removed."))
        {
            synced += 1;
        }
        archived |= line.starts_with("Change '") && line.contains("' archived as '");
    }
    (synced > 0 || archived).then(|| format!("同步 {synced} 项规范"))
}

fn render_archive_tab(
    app: &mut ArbiterApp,
    proj: &arbiter_workspace::RootProject,
    ws: &arbiter_workspace::Workspace,
    tokens: &UiTokens,
    theme: &Theme,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let ws_id = ws.id;
    let pid_del: ProjectId = proj.id;
    let wid_del = ws.id;
    let ws_is_wt = ws.is_worktree();
    let cfg = app.hub.workspace_flow_config(ws_id);
    let tasks = app.active_flow_tasks(ws_id);
    let checks = app.hub.flow_checks(ws_id);
    let (archive_bugs, _) = app.hub.flow_bugs(ws_id);
    let rows = app.collect_deliver_repo_summaries(DeliverScope::All);
    let collab_mode = app.current_spec_collab_mode();
    let spec_root = app.resolve_active_spec_root_and_change(ws_id).map(|(r, _)| r);

    let has_active_change = cfg.mode != FlowMode::Scratch && cfg.active_change.is_some();
    let slug = if has_active_change {
        cfg.active_change
            .clone()
            .or_else(|| ws.worktree_spec().and_then(|s| s.change_slug.clone()))
    } else {
        None
    };

    let auto_tasks: Vec<&FlowTask> = tasks
        .iter()
        .filter(|t| !is_manual_acceptance_task(t))
        .collect();
    let manual_tasks: Vec<&FlowTask> = tasks
        .iter()
        .filter(|t| is_manual_acceptance_task(t))
        .collect();
    let auto_done = auto_tasks
        .iter()
        .filter(|t| t.status == SwarmTaskStatus::Done)
        .count();
    let manual_done = manual_tasks
        .iter()
        .filter(|t| t.status == SwarmTaskStatus::Done)
        .count();
    let auto_unfinished = auto_tasks.len().saturating_sub(auto_done);
    let completion_pct = if auto_tasks.is_empty() {
        100
    } else {
        (auto_done * 100) / auto_tasks.len()
    };

    let passed_checks = checks
        .iter()
        .filter(|c| c.status == FlowCheckStatus::Passed)
        .count();
    let failed_checks = checks
        .iter()
        .filter(|c| c.status == FlowCheckStatus::Failed)
        .count();
    let stale_checks = checks
        .iter()
        .filter(|c| c.status == FlowCheckStatus::Stale)
        .count();
    let pending_checks = checks
        .iter()
        .filter(|c| matches!(c.status, FlowCheckStatus::Pending | FlowCheckStatus::Running))
        .count();
    let overlay = app.hub.flow_get_overlay(ws_id);
    let val_state = app.resolve_validate_report_for(ws_id, &overlay);

    let open_bug_cnt = archive_bugs.iter().filter(|b| b.closed_at.is_none()).count();
    let unsynced_bug_ids: Vec<String> = archive_bugs
        .iter()
        .filter(|b| b.closed_at.is_none() && b.revision_pending)
        .map(|b| b.id.to_string())
        .collect();

    let pending_repos_cnt = rows
        .iter()
        .filter(|r| {
            repo_is_pending_for_deliver(
                app,
                DeliverScope::All,
                r,
                collab_mode,
                spec_root.as_deref(),
                slug.as_deref(),
            )
        })
        .count();

    let is_multi_spec_archive = has_active_change
        && (rows
            .iter()
            .filter(|r| r.spec_change_dir_name.is_some())
            .count()
            > 1
            || ws.worktree_spec().is_some_and(|s| {
                !s.business_repos().is_empty() && s.mounted_repos.iter().any(|r| r.is_spec_hub)
            }));

    let busy_arch = app.busy_archive_ws.contains(&ws_id);
    let busy_del = app.busy_delete_ws.contains(&ws_id);
    let busy_git_repos = app.busy_git_repos.clone();
    let last_archive_report = app.last_archive_report.clone();
    let archive_change_key = overlay_storage_key(cfg.active_change.as_deref());
    let archive_completed = app.is_workspace_archive_completed(&overlay, &cfg);
    let irreversible = archive_completed
        || app.has_executed_irreversible_archive_action()
        || app.archive_modal_confirm_step == ArchiveConfirmStep::ArchivedPushed;

    let irreversible_banner = if irreversible {
        Some(
            h_flex()
                .w_full()
                .flex_shrink_0()
                .px_4()
                .py_2p5()
                .gap_2()
                .items_center()
                .border_b_1()
                .border_color(tokens.danger.border)
                .bg(tokens.danger.bg)
                .child(
                    Icon::new(LucideIcon::TriangleAlert)
                        .size(px(15.))
                        .text_color(tokens.danger.fg),
                )
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tokens.danger.fg)
                                .child("已进入外部不可逆状态"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.foreground)
                                .child("已执行 OpenSpec 归档、归档分支推送或 MR 创建，不支持界面一键回退；如需继续修正请在归档分支或新变更处理。"),
                        ),
                )
                .into_any_element(),
        )
    } else {
        None
    };

    // 第 1 步：结项核对清单（左栏独立滚动）
    let mut step1 = v_flex()
        .p_3()
        .gap_2p5()
        .rounded(px(ui_tokens::RADIUS_LG))
        .border_1()
        .border_color(tokens.border_default)
        .bg(tokens.surface_elevated)
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tokens.text_primary)
                .child("1. 结项核对清单"),
        )
        .child(
            h_flex()
                .gap_1p5()
                .items_center()
                .flex_wrap()
                .child(ui_tokens::status_pill(
                    format!("任务完成率 {auto_done}/{} ({completion_pct}%)", auto_tasks.len()),
                    if auto_unfinished == 0 {
                        &tokens.success
                    } else {
                        &tokens.warning
                    },
                ))
                .when(!manual_tasks.is_empty(), |el| {
                    el.child(ui_tokens::status_pill(
                        format!("[人工验收] {manual_done}/{}", manual_tasks.len()),
                        if manual_done == manual_tasks.len() {
                            &tokens.success
                        } else {
                            &tokens.info
                        },
                    ))
                })
                .child(ui_tokens::status_pill(
                    format!("自检 {passed_checks} 通过 / {failed_checks} 失败 / {} 待检", stale_checks + pending_checks),
                    if failed_checks > 0 {
                        &tokens.danger
                    } else if stale_checks + pending_checks > 0 {
                        &tokens.warning
                    } else {
                        &tokens.success
                    },
                ))
                .child(match val_state.as_ref() {
                    Some(vs) if vs.stale => ui_tokens::status_pill("规范校验待更新", &tokens.warning),
                    Some(vs) if vs.ok => ui_tokens::status_pill("规范校验通过", &tokens.success),
                    Some(_) => ui_tokens::status_pill("规范校验未通过", &tokens.danger),
                    None => ui_tokens::status_pill("规范未校验", &tokens.info),
                }),
        );

    if let Some(vs) = val_state.as_ref()
        && !vs.ok
        && !vs.report.trim().is_empty()
    {
        step1 = step1.child(
            v_flex()
                .p_2()
                .gap_1()
                .rounded(px(ui_tokens::RADIUS_SM))
                .border_1()
                .border_color(tokens.danger.border)
                .bg(tokens.danger.bg)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.danger.fg)
                        .child("规范校验详情"),
                )
                .child(
                    div()
                        .id("deliver-archive-validate-err-scroll")
                        .max_h(px(120.))
                        .overflow_y_scroll()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.foreground)
                        .child(vs.report.clone()),
                ),
        );
    }

    if pending_repos_cnt > 0 {
        step1 = step1.child(
            v_flex()
                .p_2()
                .gap_2()
                .rounded(px(ui_tokens::RADIUS_SM))
                .border_1()
                .border_color(tokens.warning.border)
                .bg(tokens.warning.bg)
                .child(
                    div()
                        .text_xs()
                        .text_color(tokens.warning.fg)
                        .child(format!(
                            "尚有 {pending_repos_cnt} 个仓库存在未提交或待推送变更，建议先提交推送后再归档。"
                        )),
                )
                .child(
                    h_flex().justify_end().child(
                        Button::new("drawer-archive-back-deliver")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::GitCommitHorizontal)
                            .label("切回阶段交付")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.deliver_drawer_tab = DeliverDrawerTab::StageDeliver;
                                cx.notify();
                            })),
                    ),
                ),
        );
    }

    if open_bug_cnt > 0 || !unsynced_bug_ids.is_empty() {
        let mut hints = Vec::new();
        if open_bug_cnt > 0 {
            hints.push(format!("尚有 {open_bug_cnt} 个未关闭 Bug"));
        }
        if !unsynced_bug_ids.is_empty() {
            hints.push(format!(
                "BUG-{} 对应的方案/需求尚未同步",
                unsynced_bug_ids.join("/")
            ));
        }
        step1 = step1.child(
            div()
                .p_2()
                .rounded(px(ui_tokens::RADIUS_SM))
                .border_1()
                .border_color(tokens.warning.border)
                .bg(tokens.warning.bg)
                .text_xs()
                .text_color(tokens.warning.fg)
                .child(format!("软提示（不阻断）：{}", hints.join("；"))),
        );
    }

    let left_col = v_flex()
        .id("deliver-drawer-archive-left-scroll")
        .w(px(380.))
        .h_full()
        .flex_shrink_0()
        .overflow_y_scroll()
        .border_r_1()
        .border_color(tokens.border_default)
        .bg(ui_tokens::surface_sidebar(theme))
        .p_3()
        .gap_2p5()
        .child(step1);

    let mut right_col = v_flex()
        .id("deliver-drawer-archive-scroll")
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .overflow_y_scroll()
        .bg(ui_tokens::surface_main(theme))
        .p_4()
        .gap_3();

    // 第 2 步：OpenSpec 归档 & 知识沉淀
    let mut all_archive_rows = rows.clone();
    if let Some(sr) = spec_root.as_ref()
        && !all_archive_rows.iter().any(|r| same_path(&r.repo_path, sr))
        && !(ws_is_wt && same_path(sr, ws.effective_dir(proj)))
        && (proj
            .spec_hub
            .as_ref()
            .is_some_and(|h| same_path(&h.path, sr))
            || sr.join("openspec").is_dir())
    {
        let hub_name = proj
            .spec_hub
            .as_ref()
            .and_then(|h| h.repo_name.clone())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| sr.file_name().and_then(|n| n.to_str()).map(str::to_string))
            .unwrap_or_else(|| "spec-hub".to_string());
        let is_git = sr.join(".git").exists();
        let (def_origin, def_branch, base_source) = if !is_git {
            (None, String::new(), ArchiveBaseSource::NonGitLocal)
        } else if let Some(cfg_b) = proj
            .repo_base_branches
            .get(&hub_name)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            (None, cfg_b.to_string(), ArchiveBaseSource::ProjectConfig)
        } else if let Some((o, b)) = app.cached_archive_auto_bases.get(sr) {
            (o.clone(), b.clone(), ArchiveBaseSource::AutoDetected)
        } else {
            (None, String::new(), ArchiveBaseSource::AutoDetected)
        };
        let (eff_o, eff_b) = app
            .archive_target_base_overrides
            .get(&hub_name)
            .cloned()
            .unwrap_or_else(|| (def_origin.clone(), def_branch.clone()));
        let probe = app
            .cached_archive_base_probes
            .get(&(sr.clone(), eff_o, eff_b))
            .cloned()
            .or_else(|| (!is_git).then_some(ArchiveBaseProbeResult::NonGitLocal));
        all_archive_rows.push(DeliverRepoSummary {
            repo_name: hub_name,
            repo_path: sr.clone(),
            branch: String::new(),
            is_spec_hub: true,
            is_main_direct_spec_hub: false,
            dirty_cnt: 0,
            ahead: 0,
            unpushed_fallback: 0,
            unpushed_base_ref: None,
            behind: 0,
            changed_files: Vec::new(),
            spec_change_dir_name: slug.clone(),
            recommended_for_scope: false,
            default_archive_base_branch: def_branch,
            default_archive_base_origin: def_origin,
            base_branch_source: base_source,
            archive_base_probe: probe,
        });
    }

    struct ArchiveRepoRowView {
        summary: DeliverRepoSummary,
        effective_origin: Option<BaseRefOrigin>,
        effective_branch: String,
        is_overridden: bool,
        is_git_repo: bool,
        is_probe_busy: bool,
        probe: Option<ArchiveBaseProbeResult>,
    }

    let mut archive_repo_views: Vec<ArchiveRepoRowView> = Vec::with_capacity(all_archive_rows.len());
    let mut any_probe_busy = false;
    let mut invalid_target_reasons: Vec<String> = Vec::new();
    for r in &all_archive_rows {
        let (effective_origin, effective_branch, is_overridden) =
            app.effective_archive_target_for_repo(r);
        let is_git_repo = r.repo_path.join(".git").exists();
        let is_probe_busy =
            app.is_archive_probe_busy(&r.repo_path, &effective_origin, &effective_branch);
        let probe = app
            .cached_archive_base_probes
            .get(&(
                r.repo_path.clone(),
                effective_origin.clone(),
                effective_branch.clone(),
            ))
            .cloned()
            .or_else(|| r.archive_base_probe.clone());
        if is_probe_busy {
            any_probe_busy = true;
        } else if let Some(ArchiveBaseProbeResult::InvalidTarget { target, reason }) = &probe {
            invalid_target_reasons.push(format!("{} ({target}): {reason}", r.repo_name));
        }
        archive_repo_views.push(ArchiveRepoRowView {
            summary: r.clone(),
            effective_origin,
            effective_branch,
            is_overridden,
            is_git_repo,
            is_probe_busy,
            probe,
        });
    }
    let has_invalid_target = !invalid_target_reasons.is_empty();

    let archive_targets: Vec<(String, PathBuf, String, bool, bool, bool)> = archive_repo_views
        .iter()
        .filter_map(|v| {
            v.summary.spec_change_dir_name.as_ref().map(|dir_name| {
                let row_invalid = matches!(
                    v.probe,
                    Some(ArchiveBaseProbeResult::InvalidTarget { .. })
                );
                (
                    v.summary.repo_name.clone(),
                    v.summary.repo_path.clone(),
                    dir_name.clone(),
                    v.summary.is_spec_hub,
                    v.is_probe_busy,
                    row_invalid,
                )
            })
        })
        .collect();

    let archive_btn_disabled =
        !has_active_change || busy_arch || any_probe_busy || has_invalid_target;
    let mut step2 = v_flex()
        .p_3()
        .gap_2()
        .rounded(px(ui_tokens::RADIUS_LG))
        .border_1()
        .border_color(if has_invalid_target && !archive_completed {
            tokens.danger.border
        } else {
            tokens.border_default
        })
        .bg(tokens.surface_elevated)
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .flex_wrap()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tokens.text_primary)
                                .child("2. OpenSpec 归档 & 知识沉淀"),
                        )
                        .when(archive_completed, |el| {
                            el.child(ui_tokens::status_pill("已归档", &tokens.success))
                        }),
                )
                .when(!archive_completed, |el| {
                    el.child(Button::new("drawer-archive-run-all")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Archive)
                        .label(if busy_arch {
                            "归档中..."
                        } else if any_probe_busy {
                            "核验中..."
                        } else if is_multi_spec_archive {
                            "顺序归档"
                        } else {
                            "执行归档"
                        })
                        .tooltip(if !has_active_change {
                            "当前工作区未绑定活跃变更或处于 Scratch 模式，不可执行归档"
                        } else if any_probe_busy {
                            "正在后台核验归档目标基准分支，请稍候..."
                        } else if has_invalid_target {
                            "存在无效的归档目标分支，请先改选有效分支或恢复默认"
                        } else if is_multi_spec_archive {
                            "按「业务子仓 → 总仓」顺序归档并沉淀知识文档"
                        } else {
                            "执行 OpenSpec 归档并沉淀知识文档"
                        })
                        .disabled(archive_btn_disabled)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if has_active_change
                                && !busy_arch
                                && !any_probe_busy
                                && !has_invalid_target
                            {
                                this.ship_archive_workspace_specs(cx);
                            }
                        })))
                }),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if archive_completed {
                    "归档已完成，可在下方确认归档分支与 MR，或清理 Worktree。"
                } else if !has_active_change {
                    "未绑定变更，已禁用归档；仅可检查归档分支与清理 Worktree。"
                } else if is_multi_spec_archive {
                    "按「业务子仓 → 需求总仓」顺序归档并生成 openspec-archive/ 分支。"
                } else {
                    "自动合并目标基准分支、沉淀 openspec/knowledge/ 知识文档并生成 openspec-archive/ 归档分支。"
                }),
        );

    if has_invalid_target && !archive_completed {
        step2 = step2.child(
            div()
                .p_2()
                .rounded(px(ui_tokens::RADIUS_SM))
                .border_1()
                .border_color(tokens.danger.border)
                .bg(tokens.danger.bg)
                .text_xs()
                .text_color(tokens.danger.fg)
                .child(format!(
                    "有 {} 个仓库的目标分支无效（阻断归档），请在下方对应仓库改选有效分支或恢复默认。",
                    invalid_target_reasons.len()
                )),
        );
    }

    if !archive_completed && !archive_repo_views.is_empty() {
        let mut repo_list = v_flex().gap_1p5();
        for view in &archive_repo_views {
            let r = &view.summary;
            let has_change_dir = r.spec_change_dir_name.is_some();
            let (target_display, mode_label, source_label) = format_archive_target_summary(
                &view.effective_origin,
                &view.effective_branch,
                view.is_overridden,
                r.base_branch_source,
                view.probe.as_ref(),
                view.is_git_repo,
            );
            let needs_base_confirm = ws_is_wt
                && view.is_git_repo
                && !view.is_overridden
                && r.base_branch_source != ArchiveBaseSource::WorktreeBase;
            let is_row_invalid = !view.is_probe_busy
                && matches!(view.probe, Some(ArchiveBaseProbeResult::InvalidTarget { .. }));

            let mut status_pills = h_flex().gap_1().items_center().flex_wrap();
            if view.is_probe_busy {
                status_pills = status_pills
                    .child(ui_tokens::status_pill("核验中…", &tokens.info));
            } else {
                match &view.probe {
                    Some(ArchiveBaseProbeResult::NonGitLocal) => {
                        status_pills = status_pills
                            .child(ui_tokens::status_pill("本地归档（非 Git）", &tokens.info));
                        if has_change_dir {
                            status_pills = status_pills
                                .child(ui_tokens::status_pill("含变更目录", &tokens.success));
                        }
                    }
                    Some(ArchiveBaseProbeResult::InvalidTarget { .. }) => {
                        status_pills = status_pills.child(ui_tokens::status_pill(
                            "目标分支无效（阻断归档）",
                            &tokens.danger,
                        ));
                        if has_change_dir {
                            status_pills = status_pills
                                .child(ui_tokens::status_pill("含变更目录", &tokens.warning));
                        }
                    }
                    Some(ArchiveBaseProbeResult::Valid { ahead_count, .. }) => {
                        if has_change_dir {
                            status_pills = status_pills
                                .child(ui_tokens::status_pill("含变更目录", &tokens.success));
                        }
                        if *ahead_count > 0 {
                            status_pills = status_pills.child(ui_tokens::status_pill(
                                format!("领先 {ahead_count} 提交"),
                                &tokens.success,
                            ));
                        } else if !has_change_dir {
                            status_pills = status_pills.child(
                                div()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded(px(ui_tokens::RADIUS_SM))
                                    .bg(theme.secondary)
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("无领先提交（跳过）"),
                            );
                        }
                    }
                    None => {
                        if !view.is_git_repo {
                            status_pills = status_pills
                                .child(ui_tokens::status_pill("本地归档（非 Git）", &tokens.info));
                        } else if app.diff_scan_inflight {
                            status_pills = status_pills
                                .child(ui_tokens::status_pill("核验中…", &tokens.info));
                        } else if has_change_dir {
                            status_pills = status_pills
                                .child(ui_tokens::status_pill("含变更目录", &tokens.success));
                        } else {
                            status_pills = status_pills.child(
                                div()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded(px(ui_tokens::RADIUS_SM))
                                    .bg(theme.secondary)
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("待核验"),
                            );
                        }
                    }
                }
            }

            let title_str = if r.is_spec_hub {
                format!("{} (总仓)", r.repo_name)
            } else {
                r.repo_name.clone()
            };

            let mut card = v_flex()
                .p_2()
                .gap_1()
                .rounded(px(ui_tokens::RADIUS_SM))
                .border_1()
                .border_color(if is_row_invalid {
                    tokens.danger.border
                } else if needs_base_confirm {
                    tokens.warning.border
                } else {
                    tokens.border_subtle
                })
                .bg(theme.background)
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_1p5()
                        .flex_wrap()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .flex_wrap()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(tokens.text_primary)
                                        .child(title_str),
                                )
                                .when(!r.branch.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .px_1p5()
                                            .py(px(1.))
                                            .rounded(px(ui_tokens::RADIUS_SM))
                                            .bg(theme.secondary)
                                            .font_family("Menlo")
                                            .text_xs()
                                            .text_color(tokens.text_secondary)
                                            .child(r.branch.clone()),
                                    )
                                })
                                .child(status_pills),
                        )
                        .when(view.is_git_repo, |el| {
                            let rn_reset = r.repo_name.clone();
                            let rp_reset = r.repo_path.clone();
                            el.child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(render_archive_base_picker(
                                        ws_id,
                                        r.repo_name.clone(),
                                        r.repo_path.clone(),
                                        target_display.clone(),
                                        view.effective_origin.clone(),
                                        view.effective_branch.clone(),
                                        view.is_overridden,
                                        busy_arch,
                                        window,
                                        cx,
                                    ))
                                    .when(view.is_overridden, |el2| {
                                        el2.child(
                                            Button::new(SharedString::from(format!(
                                                "drawer-archive-reset-base-{}",
                                                r.repo_name
                                            )))
                                            .ghost()
                                            .with_size(Size::XSmall)
                                            .label("恢复默认")
                                            .disabled(busy_arch)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.reset_archive_repo_target_base(
                                                    &rn_reset,
                                                    rp_reset.clone(),
                                                    cx,
                                                );
                                            })),
                                        )
                                    }),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .flex_wrap()
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(tokens.text_secondary)
                                .child(format!("-> {target_display}（{mode_label}）· {source_label}")),
                        )
                        .when_some(r.spec_change_dir_name.clone(), |el, dir_name| {
                            el.child(
                                div()
                                    .px_1()
                                    .py(px(1.))
                                    .rounded(px(ui_tokens::RADIUS_SM))
                                    .bg(theme.secondary)
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("changes/{dir_name}")),
                            )
                        }),
                );

            if !view.is_probe_busy
                && let Some(ArchiveBaseProbeResult::InvalidTarget { target, reason }) = &view.probe
            {
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(tokens.danger.fg)
                        .child(format!("阻断原因：目标 {target} 无效 — {reason}")),
                );
            } else if needs_base_confirm {
                card = card.child(
                    div()
                        .id(SharedString::from(format!(
                            "drawer-archive-base-note-{}",
                            r.repo_name
                        )))
                        .min_w(px(0.))
                        .truncate()
                        .text_xs()
                        .text_color(tokens.warning.fg)
                        .tooltip(|window, cx| {
                            Tooltip::new("可能复用了已有本地分支，或当前是未记录建树基准的存量工作区。请确认推导的目标分支，或点击右侧改选。")
                                .build(window, cx)
                        })
                        .child(format!(
                            "未记录建树基准，当前按「{}」推导（可右侧改选）",
                            r.base_branch_source.label()
                        )),
                );
            }

            repo_list = repo_list.child(card);
        }
        step2 = step2.child(repo_list);
    }

    if !archive_completed && archive_targets.len() > 1 && has_active_change {
        let mut single_row = h_flex().gap_1().items_center().flex_wrap().child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("单仓补归档:"),
        );
        for (rname, rpath, dir_name, is_hub, row_busy, row_invalid) in &archive_targets {
            if *is_hub {
                continue;
            }
            let rn_c = rname.clone();
            let rp_c = rpath.clone();
            let dir_c = dir_name.clone();
            let repo_busy = busy_git_repos.contains(rname);
            single_row = single_row.child(
                Button::new(SharedString::from(format!("drawer-archive-single-{rname}")))
                    .secondary()
                    .with_size(Size::XSmall)
                    .label(if repo_busy {
                        format!("{rname}...")
                    } else {
                        format!("归档 {rname}")
                    })
                    .disabled(repo_busy || busy_arch || *row_busy || *row_invalid)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.ship_archive_repo_spec(rn_c.clone(), rp_c.clone(), dir_c.clone(), cx);
                    })),
            );
        }
        step2 = step2.child(single_row);
    }

    if let Some(rep) = &last_archive_report {
        let mut rep_box = v_flex()
            .p_2()
            .gap_1p5()
            .rounded(px(ui_tokens::RADIUS_MD))
            .border_1()
            .border_color(if rep.all_ok {
                tokens.success.border
            } else {
                tokens.danger.border
            })
            .bg(if rep.all_ok {
                theme.background
            } else {
                tokens.danger.bg
            })
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if rep.all_ok {
                        tokens.success.fg
                    } else {
                        tokens.danger.fg
                    })
                    .child(if archive_completed {
                        "归档全部成功"
                    } else if rep.all_ok {
                        "单仓归档成功，可继续归档剩余仓库"
                    } else {
                        "归档未全部完成，请查看失败详情"
                    }),
            );

        for item in &rep.results {
            let tone = if item.ok {
                &tokens.success
            } else {
                &tokens.danger
            };
            let has_log = !item.message.trim().is_empty();
            let show_log = !item.ok || app.archive_report_expanded_logs.contains(&item.repo_name);
            let sync_summary = if item.ok {
                archive_spec_sync_summary(&item.message)
            } else {
                None
            };
            rep_box = rep_box.child(
                v_flex()
                    .p_2()
                    .gap_1()
                    .rounded(px(ui_tokens::RADIUS_SM))
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .bg(theme.background)
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .flex_wrap()
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .child(ui_tokens::status_pill(
                                        if item.ok { "成功" } else { "失败" },
                                        tone,
                                    ))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(tokens.text_primary)
                                            .child(if item.is_spec_hub {
                                                format!("{} (总仓)", item.repo_name)
                                            } else {
                                                item.repo_name.clone()
                                            }),
                                    ),
                            )
                            .when_some(item.knowledge_path.clone(), |el, kpath| {
                                el.child(
                                    div()
                                        .px_1p5()
                                        .py(px(1.))
                                        .rounded(px(ui_tokens::RADIUS_SM))
                                        .bg(theme.secondary)
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(theme.foreground)
                                        .child(kpath),
                                )
                            })
                            .when_some(sync_summary, |el, summary| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(summary),
                                )
                            })
                            .when(item.ok && has_log, |el| {
                                let repo_name = item.repo_name.clone();
                                el.child(
                                    Button::new(SharedString::from(format!(
                                        "drawer-archive-log-{repo_name}"
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .label(if show_log {
                                        "收起日志 ▾"
                                    } else {
                                        "查看日志 ▸"
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !this.archive_report_expanded_logs.remove(&repo_name) {
                                            this.archive_report_expanded_logs
                                                .insert(repo_name.clone());
                                        }
                                        cx.notify();
                                    })),
                                )
                            }),
                    )
                    .when(show_log && has_log, |el| {
                        el.child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(if item.ok {
                                    theme.muted_foreground
                                } else {
                                    tokens.danger.fg
                                })
                                .child(item.message.clone()),
                        )
                    }),
            );
        }

        if !rep.all_ok {
            for r in &rows {
                if let Some(dir_name) = &r.spec_change_dir_name
                    && !rep.results.iter().any(|res| res.repo_name == r.repo_name)
                {
                    rep_box = rep_box.child(
                        h_flex()
                            .p_1p5()
                            .justify_between()
                            .items_center()
                            .gap_1p5()
                            .rounded(px(ui_tokens::RADIUS_SM))
                            .border_1()
                            .border_color(tokens.border_subtle)
                            .bg(theme.background)
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .child(ui_tokens::status_pill("已跳过", &tokens.warning))
                                    .child(div().text_xs().text_color(theme.foreground).child(
                                        if r.is_spec_hub {
                                            format!("{} (总仓)", r.repo_name)
                                        } else {
                                            r.repo_name.clone()
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(dir_name.clone()),
                            ),
                    );
                }
            }

            if has_active_change {
                rep_box = rep_box.child(
                    h_flex()
                        .pt_1()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .text_color(theme.foreground)
                                .child("若无需合并 specs/ 增量，可跳过 Specs 直接归档变更目录。"),
                        )
                        .child(
                            Button::new("drawer-archive-skip-specs")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Archive)
                                .label(if busy_arch {
                                    "归档中..."
                                } else {
                                    "跳过 Specs 归档"
                                })
                                .tooltip("--skip-specs")
                                .disabled(busy_arch || any_probe_busy || has_invalid_target)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !busy_arch && !any_probe_busy && !has_invalid_target {
                                        this.ship_archive_workspace_specs_ex(true, cx);
                                    }
                                })),
                        ),
                );
            }
        }
        step2 = step2.child(rep_box);
    }
    right_col = right_col.child(step2);

    // 第 3 步：归档分支与 MR 确认（仅聚焦 openspec-archive/<branch>，禁止重复普通开发分支提交/推送控件）
    let mut step3 = v_flex()
        .p_3()
        .gap_2()
        .rounded(px(ui_tokens::RADIUS_LG))
        .border_1()
        .border_color(tokens.border_default)
        .bg(tokens.surface_elevated)
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tokens.text_primary)
                .child("3. 归档分支与 MR 确认"),
        );

    let archive_branch_items = app.collect_archive_branch_target_items();
    app.refresh_archive_branch_push_states(cx);
    let archive_branch_push_states = app.archive_branch_push_states.clone();
    let archive_push_busy = app.busy_archive_push_ws.contains(&ws_id);
    let last_archive_push_report = app
        .last_archive_push_report
        .get(&(ws_id, archive_change_key.clone()))
        .cloned();
    let mut has_pushable_archive_branch = false;
    let mut any_probing_archive_branch = false;
    let mut any_unavailable_archive_branch = false;
    for it in &archive_branch_items {
        let Some(repo_path) = it.repo_path.as_ref() else {
            any_unavailable_archive_branch = true;
            continue;
        };
        let key = (
            ws_id,
            archive_change_key.clone(),
            repo_path.to_string_lossy().to_string(),
            it.branch.clone(),
        );
        match archive_branch_push_states.get(&key) {
            Some(ArchiveBranchPushState::Pending(_)) => has_pushable_archive_branch = true,
            Some(ArchiveBranchPushState::Pushed) => {}
            Some(ArchiveBranchPushState::Unavailable(_)) => any_unavailable_archive_branch = true,
            None => any_probing_archive_branch = true,
        }
    }

    if !archive_branch_items.is_empty() {
        let any_busy_repo = archive_branch_items
            .iter()
            .any(|it| busy_git_repos.contains(&it.repo_name));
        let push_all_tooltip = if archive_push_busy || any_busy_repo {
            "正在推送归档分支，请稍候..."
        } else if has_pushable_archive_branch {
            "依次推送全部已确认存在未推送提交的 openspec-archive/* 归档分支"
        } else if any_probing_archive_branch && any_unavailable_archive_branch {
            "部分归档分支仍在核验推送状态，其余不可核验或已推送"
        } else if any_probing_archive_branch {
            "正在核验归档分支推送状态，请等待核验完成..."
        } else if any_unavailable_archive_branch {
            "存在无法核验远端状态的归档分支（详见上方各仓提示），当前无可推送分支"
        } else {
            "全部归档分支均已推送"
        };
        step3 = step3.child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("按真实仓库列表核验各归档分支待推送提交，一键依次推送。"),
                )
                .child(
                    Button::new("drawer-archive-push-all")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::ArrowUpFromLine)
                        .label(if archive_push_busy || any_busy_repo {
                            "推送中..."
                        } else {
                            "一键推送全部归档分支"
                        })
                        .tooltip(push_all_tooltip)
                        .disabled(archive_push_busy || any_busy_repo || !has_pushable_archive_branch)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !archive_push_busy {
                                this.push_all_archive_branches(cx);
                            }
                        })),
                ),
        );
    }

    if archive_branch_items.is_empty() {
        step3 = step3.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("完成第 2 步归档后，在此推送归档分支与合并 MR。"),
        );
    } else {
        for crate::state::ArchiveBranchTargetItem {
            repo_name: rname,
            repo_path,
            branch: abranch,
            mr_url: mr_url_opt,
            is_hub,
        } in archive_branch_items
        {
            let repo_busy = busy_git_repos.contains(&rname) || archive_push_busy;
            let push_state: Option<ArchiveBranchPushState> = match repo_path.as_ref() {
                None => Some(ArchiveBranchPushState::Unavailable(
                    "仓库未挂载或已从工作区移除".to_string(),
                )),
                Some(rp) => {
                    let key = (
                        ws_id,
                        archive_change_key.clone(),
                        rp.to_string_lossy().to_string(),
                        abranch.clone(),
                    );
                    archive_branch_push_states.get(&key).cloned()
                }
            };
            let status_el: AnyElement = match &push_state {
                Some(ArchiveBranchPushState::Pending(n)) => {
                    ui_tokens::status_pill(format!("待推送 ↑{n}"), &tokens.warning)
                        .into_any_element()
                }
                Some(ArchiveBranchPushState::Pushed) => {
                    ui_tokens::status_pill("已推送", &tokens.success).into_any_element()
                }
                Some(ArchiveBranchPushState::Unavailable(reason)) => {
                    let mut col = h_flex().gap_1().items_center().flex_wrap();
                    col = col.child(ui_tokens::status_pill("待核验", &tokens.warning));
                    if !reason.trim().is_empty() {
                        col = col.child(
                            div()
                                .text_xs()
                                .text_color(tokens.warning.fg)
                                .child(reason.clone()),
                        );
                    }
                    col.into_any_element()
                }
                None => ui_tokens::status_pill("核验中…", &tokens.info).into_any_element(),
            };
            let push_btn = match &push_state {
                Some(ArchiveBranchPushState::Pending(n)) => {
                    let rn_click = rname.clone();
                    let branch_click = abranch.clone();
                    let path_click = repo_path.clone();
                    Some(
                        Button::new(SharedString::from(format!(
                            "drawer-archive-push-{rname}"
                        )))
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::ArrowUpFromLine)
                        .label(if repo_busy {
                            "推送中...".to_string()
                        } else {
                            format!("推送归档分支 (↑{n})")
                        })
                        .disabled(repo_busy || path_click.is_none())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(rp) = path_click.clone() {
                                this.push_archive_branch(
                                    rn_click.clone(),
                                    rp,
                                    branch_click.clone(),
                                    cx,
                                );
                            }
                        })),
                    )
                }
                _ => None,
            };
            step3 = step3.child(
                h_flex()
                    .p_2()
                    .justify_between()
                    .items_center()
                    .gap_1p5()
                    .flex_wrap()
                    .rounded(px(ui_tokens::RADIUS_SM))
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .bg(theme.background)
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .flex_wrap()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(tokens.text_primary)
                                    .child(if is_hub {
                                        format!("{rname} (总仓)")
                                    } else {
                                        rname.clone()
                                    }),
                            )
                            .child(ui_tokens::status_pill(abranch, &tokens.info))
                            .child(status_el),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .when_some(push_btn, |el, b| el.child(b))
                            .when_some(mr_url_opt, |el, url| {
                                let url_open = url.clone();
                                el.child(
                                    Button::new(SharedString::from(format!(
                                        "drawer-archive-mr-{rname}"
                                    )))
                                    .secondary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::ExternalLink)
                                    .label("打开 MR 确认合并")
                                    .tooltip(url)
                                    .on_click(move |_, _, cx| {
                                        cx.open_url(&url_open);
                                    }),
                                )
                            }),
                    ),
            );
        }
    }
    if let Some(push_rep) = last_archive_push_report {
        if !push_rep.is_empty() {
            let skipped_cnt = push_rep.iter().filter(|o| o.skipped).count();
            let failed_cnt = push_rep.iter().filter(|o| !o.ok && !o.skipped).count();
            let success_cnt = push_rep.iter().filter(|o| o.ok && !o.skipped).count();
            let has_failed = failed_cnt > 0;
            let has_skipped = skipped_cnt > 0;
            let mut rep_box = v_flex()
                .p_2()
                .gap_1p5()
                .rounded(px(ui_tokens::RADIUS_MD))
                .border_1()
                .border_color(if has_failed {
                    tokens.danger.border
                } else if has_skipped {
                    tokens.warning.border
                } else {
                    tokens.success.border
                })
                .bg(if has_failed {
                    tokens.danger.bg
                } else if has_skipped {
                    tokens.warning.bg
                } else {
                    theme.background
                })
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if has_failed {
                            tokens.danger.fg
                        } else if has_skipped {
                            tokens.warning.fg
                        } else {
                            tokens.success.fg
                        })
                        .child({
                            let mut title = format!(
                                "归档分支推送结果：成功 {success_cnt} / {} 个分支",
                                push_rep.len()
                            );
                            if failed_cnt > 0 {
                                title.push_str(&format!("，失败 {failed_cnt}"));
                            }
                            if skipped_cnt > 0 {
                                title.push_str(&format!("，跳过 {skipped_cnt}"));
                            }
                            title
                        }),
                );
            for outcome in &push_rep {
                let tone = if outcome.skipped {
                    &tokens.warning
                } else if outcome.ok {
                    &tokens.success
                } else {
                    &tokens.danger
                };
                let status_label = if outcome.skipped {
                    "跳过"
                } else if outcome.ok {
                    "成功"
                } else {
                    "失败"
                };
                rep_box = rep_box.child(
                    h_flex()
                        .w_full()
                        .p_1p5()
                        .gap_1p5()
                        .items_center()
                        .flex_wrap()
                        .rounded(px(ui_tokens::RADIUS_SM))
                        .border_1()
                        .border_color(tokens.border_subtle)
                        .bg(theme.background)
                        .child(ui_tokens::status_pill(status_label, tone))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(tokens.text_primary)
                                .child(format!("{} · {}", outcome.repo_name, outcome.branch)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .text_color(if outcome.ok || outcome.skipped {
                                    theme.muted_foreground
                                } else {
                                    tokens.danger.fg
                                })
                                .child(outcome.summary.clone()),
                        ),
                );
            }
            step3 = step3.child(rep_box);
        }
    }
    right_col = right_col.child(step3);

    // 第 4 步：Worktree 与分支清理（仅 Worktree 工作区显示）
    if ws_is_wt {
        let mounted_repos = ws.worktree_spec().map(|s| s.mounted_repos.as_slice());
        let branch_cleanup_previews: Vec<String> = rows
            .iter()
            .filter_map(|r| {
                let branch = r.branch.trim();
                if branch.is_empty() {
                    return None;
                }
                let mounted_base = mounted_repos.and_then(|list| {
                    list.iter()
                        .find(|m| m.repo_name == r.repo_name)
                        .and_then(|m| m.base_branch.as_deref())
                });
                let is_protected_name = |name: &str| -> bool {
                    if matches!(
                        name,
                        "main" | "master" | "develop" | "dev" | "preview" | "beta" | "HEAD"
                    ) {
                        return true;
                    }
                    if mounted_base
                        .is_some_and(|b| b == name || normalize_branch_short_name(b, None) == name)
                    {
                        return true;
                    }
                    let def_short =
                        normalize_branch_short_name(&r.default_archive_base_branch, None);
                    !def_short.is_empty() && def_short == name
                };
                if is_protected_name(branch) {
                    return None;
                }
                let orig = branch.strip_prefix("openspec-archive/").unwrap_or(branch);
                if branch.starts_with("openspec-archive/") && is_protected_name(orig) {
                    Some(format!("{} ({branch})", r.repo_name))
                } else {
                    Some(format!(
                        "{} ({orig}、openspec-archive/{orig})",
                        r.repo_name
                    ))
                }
            })
            .collect();

        right_col = right_col.child(
            v_flex()
                .p_3()
                .gap_2()
                .rounded(px(ui_tokens::RADIUS_LG))
                .border_1()
                .border_color(if pending_repos_cnt > 0 {
                    tokens.warning.border
                } else {
                    tokens.border_default
                })
                .bg(tokens.surface_elevated)
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .flex_wrap()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(tokens.text_primary)
                                        .child("4. Worktree 与分支清理"),
                                )
                                .child(if pending_repos_cnt == 0 {
                                    ui_tokens::status_pill("全部已干净", &tokens.success)
                                } else {
                                    ui_tokens::status_pill(
                                        format!("尚有 {pending_repos_cnt} 仓未同步"),
                                        &tokens.warning,
                                    )
                                }),
                        )
                        .child(
                            Button::new("drawer-archive-cleanup-wt")
                                .danger()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Trash)
                                .label(if busy_del {
                                    "清理中..."
                                } else {
                                    "清理 Worktree"
                                })
                                .disabled(busy_del)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !busy_del {
                                        this.delete_workspace_by_id(pid_del, wid_del, false, cx);
                                    }
                                })),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("校验无待提交或未推送变更后，移除 Worktree 与归档分支。"),
                )
                .when(!branch_cleanup_previews.is_empty(), |el| {
                    el.child(
                        div()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "待清理分支: {}",
                                branch_cleanup_previews.join("、")
                            )),
                    )
                }),
        );
    }

    v_flex()
        .flex_1()
        .min_h(px(0.))
        .overflow_hidden()
        .when_some(irreversible_banner, |el, banner| el.child(banner))
        .child(
            h_flex()
                .w_full()
                .flex_1()
                .min_h(px(0.))
                .overflow_hidden()
                .child(left_col)
                .child(right_col),
        )
        .into_any_element()
}
