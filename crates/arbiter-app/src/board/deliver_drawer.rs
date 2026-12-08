use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use arbiter_plugin::sync_proposal_to_target_repos;
use arbiter_swarm::{
    FlowCheckItem, FlowCheckKind, FlowCheckStatus, FlowMode, FlowRuntimeOverlay, FlowTask,
    SwarmTaskStatus,
};
use arbiter_workspace::{ProjectId, WorkspaceId};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::board::subbar::{self, SubbarItem};
use crate::modals::render_modern_checkbox;
use crate::state::{
    ArbiterApp, ArchiveConfirmStep, CodeSubMode, DeliverDrawerTab, DeliverRepoSummary,
    DeliverScope, MainTab, SpecCollabMode, build_incremental_commit_msg, is_manual_acceptance_task,
    match_file_for_deliver_scope,
};
use crate::ui_tokens::{self, UiTokens};

thread_local! {
    static LAST_DRAWER_WS_ID: Cell<Option<WorkspaceId>> = const { Cell::new(None) };
    static INITIALIZED_DELIVER_DRAWER_WS: RefCell<HashSet<WorkspaceId>> = RefCell::new(HashSet::new());
    static USER_CLEARED_FILES_WS: RefCell<HashSet<WorkspaceId>> = RefCell::new(HashSet::new());
    static TIMELINE_EXPANDED: Cell<bool> = const { Cell::new(false) };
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

fn is_local_spec_root_repo(
    collab_mode: SpecCollabMode,
    repo: &DeliverRepoSummary,
    spec_root: Option<&Path>,
) -> bool {
    collab_mode == SpecCollabMode::LocalDir
        && (repo.is_spec_hub || spec_root.is_some_and(|sr| same_path(&repo.repo_path, sr)))
}

fn repo_has_remote_for_deliver(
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
    repo: &DeliverRepoSummary,
    collab_mode: SpecCollabMode,
    spec_root: Option<&Path>,
    active_slug: Option<&str>,
) -> bool {
    if collab_mode == SpecCollabMode::LocalDir {
        if repo.is_spec_hub {
            return false;
        }
        if spec_root.is_some_and(|sr| same_path(&repo.repo_path, sr)) {
            let has_non_openspec_dirty = repo.changed_files.iter().take(repo.dirty_cnt).any(|f| {
                let norm = f.trim_start_matches("./").replace('\\', "/");
                !norm.starts_with("openspec/")
            });
            return has_non_openspec_dirty || repo.ahead > 0 || repo.unpushed_fallback > 0;
        }
    }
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
            .any(|f| match_file_for_deliver_scope(f, DeliverScope::All, chg_dir, true));
        return has_matching || repo.ahead > 0 || repo.unpushed_fallback > 0;
    }
    repo.dirty_cnt > 0 || repo.ahead > 0 || repo.unpushed_fallback > 0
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
    USER_CLEARED_FILES_WS.with(|set| {
        set.borrow_mut().remove(&ws_id);
    });
}

fn ensure_drawer_initial_state(app: &mut ArbiterApp, ws_id: WorkspaceId) {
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
        USER_CLEARED_FILES_WS.with(|set| set.borrow_mut().remove(&ws_id));
        let default_scope = app
            .board_prev_sub_view_before_deliver
            .get(&ws_id)
            .copied()
            .map(DeliverScope::from_board_sub_view)
            .unwrap_or_else(|| DeliverScope::from_board_sub_view(app.active_board_sub_view()));
        app.deliver_modal_scope = default_scope;
        app.reset_deliver_selected_files_for_scope(default_scope);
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
                        crate::board::is_overlay_archived(&this.hub.flow_get_overlay(id))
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
                    "请先在左侧工作空间树选择一个工作区。",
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

    ensure_drawer_initial_state(app, ws.id);

    let ws_id = ws.id;
    let collab_mode = app.current_spec_collab_mode();
    let cfg = app.hub.workspace_flow_config(ws_id);
    let overlay = app.hub.flow_get_overlay(ws_id);
    let has_active_change = cfg.mode != FlowMode::Scratch && cfg.active_change.is_some();
    let active_slug = has_active_change
        .then(|| {
            cfg.active_change
                .clone()
                .or_else(|| ws.worktree_spec().and_then(|s| s.change_slug.clone()))
        })
        .flatten();
    let change_badge = if let Some(slug) = active_slug.as_ref() {
        slug.clone()
    } else if cfg.mode == FlowMode::Scratch {
        "Scratch 模式".to_string()
    } else {
        "未绑定变更".to_string()
    };

    let summary_text = match active_tab {
        DeliverDrawerTab::StageDeliver => {
            let scope = app.deliver_modal_scope;
            let spec_root = app.resolve_active_spec_root_and_change(ws_id).map(|(r, _)| r);
            let repos = app.collect_deliver_repo_summaries(scope);
            let pending_cnt = repos
                .iter()
                .filter(|r| {
                    repo_is_pending_for_deliver(
                        r,
                        collab_mode,
                        spec_root.as_deref(),
                        active_slug.as_deref(),
                    )
                })
                .count();
            if pending_cnt > 0 {
                format!("待交付 {pending_cnt} 仓 · 交付记录 {}", overlay.deliveries.len())
            } else {
                format!("全部已同步 · 交付记录 {}", overlay.deliveries.len())
            }
        }
        DeliverDrawerTab::Archive => {
            let tasks = app.active_flow_tasks(ws_id);
            let auto_total = tasks.iter().filter(|t| !is_manual_acceptance_task(t)).count();
            let auto_done = tasks
                .iter()
                .filter(|t| !is_manual_acceptance_task(t) && t.status == SwarmTaskStatus::Done)
                .count();
            let archived = app.has_executed_irreversible_archive_action()
                || crate::board::is_overlay_archived(&overlay);
            if archived {
                "已归档".to_string()
            } else if !has_active_change {
                "未绑定变更 · 仅支持仓库检查与清理".to_string()
            } else {
                format!("任务 {auto_done}/{auto_total}")
            }
        }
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
            .child(
                div()
                    .text_xs()
                    .text_color(tokens.text_secondary)
                    .child(summary_text),
            )
            .into_any_element(),
    );

    let subbar = subbar::render_board_subbar(subbar_items, right_slot, &theme, cx);

    let body = match active_tab {
        DeliverDrawerTab::StageDeliver => {
            render_stage_deliver_tab(app, &proj, &ws, &tokens, &theme, window, cx)
        }
        DeliverDrawerTab::Archive => {
            render_archive_tab(app, &proj, &ws, &tokens, &theme, cx)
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
                r,
                collab_mode,
                spec_root.as_deref(),
                active_slug.as_deref(),
            )
        })
        .count();
    let total_dirty_files: usize = repos.iter().map(|r| r.dirty_cnt).sum();
    let total_selected_files: usize = app.deliver_selected_files.values().map(|s| s.len()).sum();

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
        scope_buttons = scope_buttons.child(btn.on_click(cx.listener(move |this, _, _, cx| {
            USER_CLEARED_FILES_WS.with(|set| set.borrow_mut().remove(&ws_id));
            this.set_deliver_modal_scope(sc, cx);
        })));
    }

    let scope_summary = h_flex()
        .gap_2()
        .items_center()
        .flex_wrap()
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

    left_col = left_col.child(render_consistency_radar(
        collab_mode,
        has_active_change,
        &overlay,
        &tasks,
        &checks,
        tokens,
        theme,
    ));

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

    if repos.is_empty() {
        right_col = right_col.child(div().flex_1().flex().items_center().justify_center().child(
            ui_tokens::empty_state_view(
                LucideIcon::GitCommitHorizontal,
                "暂无可交付仓库",
                "当工作区存在代码或文档变更时，可在此按文件精确提交并推送。",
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
    collab_mode: SpecCollabMode,
    has_active_change: bool,
    overlay: &FlowRuntimeOverlay,
    tasks: &[FlowTask],
    checks: &[FlowCheckItem],
    tokens: &UiTokens,
    theme: &Theme,
) -> AnyElement {
    let open_bug_cnt = overlay.bugs.iter().filter(|b| b.closed_at.is_none()).count();
    let review_cnt = tasks
        .iter()
        .filter(|t| t.status == SwarmTaskStatus::Review)
        .count();
    let tasks_need_check =
        has_active_change && !tasks.is_empty() && overlay.design_revision > overlay.tasks_synced_design_rev;
    let failed_checks = checks
        .iter()
        .filter(|c| c.status == FlowCheckStatus::Failed)
        .count();
    let stale_checks = checks
        .iter()
        .filter(|c| c.status == FlowCheckStatus::Stale)
        .count();

    let mut row = h_flex()
        .w_full()
        .p_2()
        .gap_1p5()
        .items_center()
        .flex_wrap()
        .rounded(px(ui_tokens::RADIUS_MD))
        .border_1()
        .border_color(tokens.border_default)
        .bg(tokens.surface_elevated)
        .child(ui_tokens::status_pill(collab_mode.label(), &tokens.info));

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
    if !tasks_need_check
        && review_cnt == 0
        && open_bug_cnt == 0
        && failed_checks == 0
        && stale_checks == 0
    {
        row = row.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("状态一致"),
        );
    }

    row.into_any_element()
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
    repo: &DeliverRepoSummary,
    tokens: &UiTokens,
    theme: &Theme,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let busy_this = app.busy_git_repos.contains(&repo.repo_name);
    let has_unpushed = repo.ahead > 0 || repo.unpushed_fallback > 0;
    let unpushed_total = repo.ahead.max(repo.unpushed_fallback);
    let is_local_spec_root = is_local_spec_root_repo(collab_mode, repo, spec_root);
    let has_remote = repo_has_remote_for_deliver(app, collab_mode, repo, spec_root);
    let local_commit_blocked =
        collab_mode == SpecCollabMode::LocalDir && (scope == DeliverScope::Requirement || is_local_spec_root);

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
                    || match_file_for_deliver_scope(f, scope, change_dir, true)
            })
            .cloned()
            .collect();
        let scope_matched_files: Vec<String> = dirty_files
            .iter()
            .filter(|f| match_file_for_deliver_scope(f, scope, change_dir, repo.is_main_direct_spec_hub))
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

        let rp_all = repo.repo_path.clone();
        let selectable_for_all = selectable_files.clone();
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
                            .on_click(cx.listener(move |this, _, _, cx| {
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
                            })),
                        )
                        .child(
                            Button::new(SharedString::from(format!(
                                "drawer-repo-rescope-{}",
                                repo.repo_name
                            )))
                            .ghost()
                            .with_size(Size::XSmall)
                            .label("按作用域重选")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                USER_CLEARED_FILES_WS.with(|set| {
                                    set.borrow_mut().remove(&ws_id);
                                });
                                this.set_deliver_repo_all_files_selected(
                                    &rp_reselect,
                                    &scope_files_for_reselect,
                                    !scope_files_for_reselect.is_empty(),
                                    cx,
                                );
                            })),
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
                || match_file_for_deliver_scope(rel_path, scope, change_dir, true);
            let checked = allowed && selected_set.contains(rel_path);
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
                    .on_click(cx.listener(move |this, _, _, cx| {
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
        let rname_gen = repo.repo_name.clone();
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
                        .label("✨")
                        .tooltip("按本轮增量生成提交说明")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let overlay_now = this.hub.flow_get_overlay(ws_id);
                            let slug_now = this
                                .hub
                                .workspace_flow_config(ws_id)
                                .active_change
                                .unwrap_or_default();
                            let eff_slug = if slug_now.trim().is_empty() {
                                rname_gen.as_str()
                            } else {
                                slug_now.trim()
                            };
                            let msg = build_incremental_commit_msg(scope, &overlay_now, eff_slug);
                            let ent = this.ensure_deliver_commit_input(&rname_gen, window, cx);
                            ent.update(cx, |i, cx| i.set_value(&msg, window, cx));
                            cx.notify();
                        })),
                    ),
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
    } else {
        card = card.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("工作树干净，无待提交或待推送变更"),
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

fn render_archive_tab(
    app: &mut ArbiterApp,
    proj: &arbiter_workspace::RootProject,
    ws: &arbiter_workspace::Workspace,
    tokens: &UiTokens,
    theme: &Theme,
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
        .filter(|r| repo_is_pending_for_deliver(r, collab_mode, spec_root.as_deref(), slug.as_deref()))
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
    let irreversible = app.has_executed_irreversible_archive_action()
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

    if !has_active_change {
        step1 = step1.child(
            div()
                .p_2()
                .rounded(px(ui_tokens::RADIUS_SM))
                .border_1()
                .border_color(tokens.info.border)
                .bg(tokens.info.bg)
                .text_xs()
                .text_color(tokens.info.fg)
                .child("当前工作区未绑定活跃变更（或处于 Scratch 模式），不支持 OpenSpec 归档；可在阶段交付提交代码，或直接检查归档分支与清理 Worktree。"),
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
    let archive_targets: Vec<(String, PathBuf, String, bool)> = rows
        .iter()
        .filter_map(|r| {
            r.spec_change_dir_name.as_ref().map(|dir_name| {
                (
                    r.repo_name.clone(),
                    r.repo_path.clone(),
                    dir_name.clone(),
                    r.is_spec_hub,
                )
            })
        })
        .collect();

    let archive_btn_disabled = !has_active_change || busy_arch;
    let mut step2 = v_flex()
        .p_3()
        .gap_2()
        .rounded(px(ui_tokens::RADIUS_LG))
        .border_1()
        .border_color(tokens.border_default)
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
                        .when_some(slug.clone(), |el, chg| {
                            el.child(ui_tokens::status_pill(chg, &tokens.info))
                        })
                        .when(!has_active_change, |el| {
                            el.child(ui_tokens::status_pill("未绑定活跃变更", &tokens.warning))
                        }),
                )
                .child(
                    Button::new("drawer-archive-run-all")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Archive)
                        .label(if busy_arch {
                            "归档中..."
                        } else if is_multi_spec_archive {
                            "顺序归档"
                        } else {
                            "执行归档"
                        })
                        .tooltip(if !has_active_change {
                            "当前工作区未绑定活跃变更或处于 Scratch 模式，不可执行归档"
                        } else if is_multi_spec_archive {
                            "按「业务子仓 → 总仓」顺序归档并沉淀知识文档"
                        } else {
                            "执行 OpenSpec 归档并沉淀知识文档"
                        })
                        .disabled(archive_btn_disabled)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if has_active_change && !busy_arch {
                                this.ship_archive_workspace_specs(cx);
                            }
                        })),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if !has_active_change {
                    "当前工作区未绑定活跃变更（或处于 Scratch 模式），已禁点归档；可直接检查归档分支或清理 Worktree。"
                } else if is_multi_spec_archive {
                    "按「业务子仓 → 需求总仓 (SpecHub)」顺序归档、沉淀 openspec/knowledge/ 并生成 openspec-archive/ 分支。"
                } else {
                    "自动合并主分支、沉淀 openspec/knowledge/ 知识文档并生成 openspec-archive/ 归档分支。"
                }),
        );

    if !archive_targets.is_empty() {
        let mut pills = h_flex().gap_1().items_center().flex_wrap();
        for (rname, _, dir_name, is_hub) in &archive_targets {
            let lbl = if *is_hub {
                format!("{rname} (总仓)")
            } else if slug.as_deref() != Some(dir_name.as_str()) {
                format!("{rname} · {dir_name}")
            } else {
                rname.clone()
            };
            pills = pills.child(
                div()
                    .px_1p5()
                    .py(px(1.))
                    .rounded(px(ui_tokens::RADIUS_SM))
                    .bg(theme.secondary)
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(theme.foreground)
                    .child(lbl),
            );
        }
        step2 = step2.child(pills);
    }

    if archive_targets.len() > 1 && has_active_change {
        let mut single_row = h_flex().gap_1().items_center().flex_wrap().child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("单仓补归档:"),
        );
        for (rname, rpath, dir_name, is_hub) in &archive_targets {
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
                    .disabled(repo_busy || busy_arch)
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
                    .child(if rep.all_ok {
                        "归档全部成功"
                    } else {
                        "部分仓库归档失败，后续仓库与总仓已保护性中止"
                    }),
            );

        for item in &rep.results {
            let tone = if item.ok {
                &tokens.success
            } else {
                &tokens.danger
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
                            .justify_between()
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
                            }),
                    )
                    .when(!item.message.trim().is_empty(), |el| {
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
                                .disabled(busy_arch)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !busy_arch {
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

    let mut archive_branch_items: Vec<(String, String, Option<String>, usize, bool)> = Vec::new();
    if let Some(rep) = &last_archive_report {
        for item in &rep.results {
            if let Some(abr) = &item.archive_branch {
                let matching_row = rows.iter().find(|r| r.repo_name == item.repo_name);
                let pending_push = matching_row
                    .filter(|r| r.branch == *abr || r.branch.starts_with("openspec-archive/"))
                    .map(|r| r.ahead.max(r.unpushed_fallback))
                    .unwrap_or(0);
                archive_branch_items.push((
                    item.repo_name.clone(),
                    abr.clone(),
                    item.mr_url.clone(),
                    pending_push,
                    item.is_spec_hub,
                ));
            }
        }
    }
    for r in &rows {
        if r.branch.starts_with("openspec-archive/")
            && !archive_branch_items
                .iter()
                .any(|(rn, _, _, _, _)| rn == &r.repo_name)
        {
            archive_branch_items.push((
                r.repo_name.clone(),
                r.branch.clone(),
                None,
                r.ahead.max(r.unpushed_fallback),
                r.is_spec_hub,
            ));
        }
    }

    if archive_branch_items.is_empty() {
        step3 = step3.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("请先在第 2 步完成 OpenSpec 归档，生成 openspec-archive/<分支> 后在此确认推送与合并 MR。"),
        );
    } else {
        for (rname, abranch, mr_url_opt, pending_push, is_hub) in archive_branch_items {
            let rn_push = rname.clone();
            let repo_busy = busy_git_repos.contains(&rname);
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
                            .child(ui_tokens::status_pill(abranch, &tokens.info)),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .when(pending_push > 0, |el| {
                                el.child(
                                    Button::new(SharedString::from(format!(
                                        "drawer-archive-push-{rname}"
                                    )))
                                    .secondary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::ArrowUpFromLine)
                                    .label(if repo_busy {
                                        "推送中...".to_string()
                                    } else {
                                        format!("推送归档分支 (↑{pending_push})")
                                    })
                                    .disabled(repo_busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.push_workspace_repos(Some(rn_push.clone()), cx);
                                    })),
                                )
                            })
                            .when(pending_push == 0, |el| {
                                el.child(ui_tokens::status_pill("已推送", &tokens.success))
                            })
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
    right_col = right_col.child(step3);

    // 第 4 步：Worktree 与分支清理（仅 Worktree 工作区显示）
    if ws_is_wt {
        let branch_cleanup_previews: Vec<String> = rows
            .iter()
            .filter(|r| {
                !r.branch.is_empty()
                    && !matches!(
                        r.branch.as_str(),
                        "main" | "master" | "develop" | "dev" | "HEAD"
                    )
            })
            .map(|r| {
                let orig = r.branch.strip_prefix("openspec-archive/").unwrap_or(&r.branch);
                format!("{} ({}、openspec-archive/{})", r.repo_name, orig, orig)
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
                        .child("校验未提交修改、未追踪文件与未推送提交后移除 Worktree，并清理本地业务分支与 openspec-archive/ 归档分支（若存在脏改动将弹出强制清理确认）。"),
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
