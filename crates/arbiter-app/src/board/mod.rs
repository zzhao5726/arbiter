use std::fs;
use std::path::{Path, PathBuf};

use arbiter_plugin::{parse_proposal_version_header, OpenSpecWorkspaceSnapshot};
use arbiter_swarm::{
    critic_version, BugRecord, CriticOutcome, FlowMode, FlowRuntimeOverlay,
    FlowTask, StageFlowKind, StageSlot, SwarmTaskStatus, WorkspaceFlowConfig,
    REQUIREMENT_PHASE_TAG,
};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Icon, Sizable as _, Size, Theme};
use gpui_kit::base::Disableable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::board::req_view::render_shared_physical_repo_compact_banner;
use crate::board::subbar::render_board_session_selector_weak;
use crate::state::{
    is_critic_ok, is_manual_acceptance_task, same_normalized_path, ArbiterApp, BoardSubView,
    NewRequirementMode, ReqSubTab,
};
use crate::ui_tokens;

pub(crate) mod bugs_view;
pub(crate) mod deliver_drawer;
pub(crate) mod design_view;
pub(crate) mod req_view;
pub(crate) mod subbar;
pub(crate) mod tasks_view;

fn resolve_proposal_path(
    spec_root: &Path,
    slug: &str,
    snap: Option<&OpenSpecWorkspaceSnapshot>,
) -> PathBuf {
    snap.and_then(|s| {
        s.artifacts
            .iter()
            .find(|a| a.id == "proposal")
            .and_then(|a| a.resolved_path.clone())
    })
    .unwrap_or_else(|| {
        spec_root
            .join("openspec")
            .join("changes")
            .join(slug)
            .join("proposal.md")
    })
}

fn format_flow_ts(ts: i64) -> String {
    if ts <= 0 {
        return "--:--".to_string();
    }
    let local = ts + 8 * 3600;
    let secs = local.rem_euclid(86_400);
    format!("{:02}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
}

/// 判断当前规范根和变更是否已归档。旧事件只有当前根的归档目录能证明其归属。
pub(crate) fn is_overlay_archived(overlay: &FlowRuntimeOverlay, cfg: &WorkspaceFlowConfig) -> bool {
    let Some(root) = cfg.spec_root.as_deref() else {
        return false;
    };
    let mut has_legacy_event = false;
    for event in &overlay.stage_history {
        if event.stage != "archive"
            || !matches!(event.kind, StageFlowKind::Advance | StageFlowKind::StageDeliver)
        {
            continue;
        }
        if let Some(source) = &event.archive_source {
            let same_change = cfg.active_change.as_deref() == Some(source.change.as_str())
                || (cfg.mode == FlowMode::Scratch && cfg.active_change.is_none());
            if same_change
                && (source.spec_root == root || same_normalized_path(&source.spec_root, root))
            {
                return true;
            }
        } else {
            has_legacy_event = true;
        }
    }
    let Some(change) = cfg.active_change.as_deref().filter(|_| has_legacy_event) else {
        return false;
    };
    let changes_dir = root.join("openspec").join("changes");
    !changes_dir.join(change).exists()
        && fs::read_dir(changes_dir.join("archive")).is_ok_and(|mut entries| {
            entries.any(|entry| {
                let Ok(entry) = entry else { return false };
                if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    return false;
                }
                let name = entry.file_name();
                let Some(name) = name.to_str() else {
                    return false;
                };
                name == change
                    || name
                        .strip_suffix(change)
                        .and_then(|prefix| prefix.strip_suffix('-'))
                        .is_some_and(|date| {
                            date.len() == 10
                                && chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok()
                        })
            })
        })
}

/// 判断顶栏交付按钮是否应提示「交付 · 可归档」
pub(crate) fn is_archive_ready_hint(
    tasks: &[FlowTask],
    bugs: &[BugRecord],
    deliver_count: usize,
    has_active_change: bool,
    already_archived: bool,
) -> bool {
    !tasks.is_empty()
        && tasks.iter().all(|t| t.status == SwarmTaskStatus::Done)
        && !bugs.iter().any(|b| b.closed_at.is_none())
        && deliver_count == 0
        && has_active_change
        && !already_archived
}

fn menu_action_row(
    id: impl Into<ElementId>,
    icon: LucideIcon,
    label: impl Into<SharedString>,
    badge: Option<String>,
    danger: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let tokens = ui_tokens::UiTokens::from_theme(theme);
    let label: SharedString = label.into();
    let fg = if danger { tokens.danger.fg } else { theme.foreground };
    let icon_fg = if danger {
        tokens.danger.fg
    } else {
        theme.muted_foreground
    };
    h_flex()
        .id(id.into())
        .w_full()
        .px_2()
        .py_1p5()
        .gap_2()
        .items_center()
        .justify_between()
        .rounded(px(4.))
        .cursor_pointer()
        .hover(move |s| s.bg(tokens.row_hover))
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .gap_1p5()
                .items_center()
                .child(Icon::new(icon).size(px(13.)).text_color(icon_fg))
                .child(div().text_xs().text_color(fg).truncate().child(label)),
        )
        .when_some(badge, |el, b| {
            el.child(
                div()
                    .flex_shrink_0()
                    .px_1()
                    .py(px(1.))
                    .rounded_sm()
                    .bg(theme.secondary)
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(b),
            )
        })
}

struct ChangePickerInput {
    filter_input: Entity<InputState>,
    openspec_loading: bool,
    cur_root: Option<PathBuf>,
    changes_with_titles: Vec<(String, String)>,
    branch_changes: Vec<arbiter_plugin::PendingHubChange>,
    cfg: WorkspaceFlowConfig,
}

impl ChangePickerInput {
    fn from_app(
        app: &ArbiterApp,
        cfg: WorkspaceFlowConfig,
        snap: Option<&OpenSpecWorkspaceSnapshot>,
    ) -> Self {
        let cur_root = cfg
            .spec_root
            .clone()
            .or_else(|| snap.and_then(|s| s.spec_root.clone()));
        let changes_with_titles = snap
            .map(|s| {
                s.changes
                    .iter()
                    .map(|slug| {
                        let title =
                            app.resolve_change_display_title(cur_root.as_deref(), slug);
                        (slug.clone(), title)
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            filter_input: app.board_change_filter_input.clone(),
            openspec_loading: app.openspec_loading,
            cur_root,
            changes_with_titles,
            branch_changes: snap.map(|s| s.branch_changes.clone()).unwrap_or_default(),
            cfg,
        }
    }
}

fn render_change_picker_body(
    input: ChangePickerInput,
    prefix_id: &'static str,
    close_overflow_menu: bool,
    app_weak: WeakEntity<ArbiterApp>,
    cx: &mut Context<PopoverState>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let ChangePickerInput {
        filter_input,
        openspec_loading,
        cur_root,
        changes_with_titles,
        branch_changes,
        cfg,
    } = input;
    let raw_query = filter_input.read(cx).value().to_string();
    let query_terms: Vec<String> = raw_query
        .split_whitespace()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let matches_query = |haystack: &str| -> bool {
        if query_terms.is_empty() {
            return true;
        }
        let lower = haystack.to_ascii_lowercase();
        query_terms.iter().all(|t| lower.contains(t.as_str()))
    };
    let has_query = !raw_query.trim().is_empty();

    let filter_clear = filter_input.clone();
    let w_refresh = app_weak.clone();

    let search_bar = h_flex()
        .gap_1()
        .items_center()
        .pb_1p5()
        .child(div().flex_1().child(Input::new(&filter_input).small()))
        .when(has_query, |el| {
            el.child(
                Button::new(SharedString::from(format!("{prefix_id}-filter-clear")))
                    .ghost()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::X)
                    .on_click(move |_, window, cx| {
                        filter_clear.update(cx, |input, cx| {
                            input.set_value("", window, cx);
                            input.focus(window, cx);
                        });
                    }),
            )
        })
        .child(
            Button::new(SharedString::from(format!("{prefix_id}-refresh")))
                .ghost()
                .with_size(Size::XSmall)
                .icon(LucideIcon::RefreshCw)
                .disabled(openspec_loading)
                .tooltip("拉取并刷新变更列表")
                .on_click(move |_, _, cx| {
                    if let Some(ent) = w_refresh.upgrade() {
                        ent.update(cx, |this, cx| {
                            this.refresh_openspec_snapshot_with_fetch(true, cx);
                        });
                    }
                }),
        );

    let mut list_col = v_flex()
        .id(SharedString::from(format!("{prefix_id}-scroll")))
        .max_h(px(220.))
        .overflow_y_scroll()
        .gap(px(2.));

    if matches_query("临时任务 scratch 不写仓库") {
        let w_scr = app_weak.clone();
        let active = cfg.mode == FlowMode::Scratch;
        list_col = list_col.child(
            h_flex()
                .id(SharedString::from(format!("{prefix_id}-scratch")))
                .px_2()
                .py_1()
                .gap_1p5()
                .items_center()
                .rounded(px(4.))
                .cursor_pointer()
                .bg(if active { tokens.row_active } else { theme.transparent })
                .hover(move |s| {
                    s.bg(if active { tokens.row_active } else { tokens.row_hover })
                })
                .child(
                    Icon::new(if active {
                        LucideIcon::Check
                    } else {
                        LucideIcon::ListTodo
                    })
                    .size(px(12.))
                    .text_color(if active { theme.primary } else { theme.muted_foreground }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(if active { theme.primary } else { theme.foreground })
                        .child("临时任务 (Scratch)"),
                )
                .on_click(cx.listener(move |state, _, window, cx| {
                    state.dismiss(window, cx);
                    if let Some(ent) = w_scr.upgrade() {
                        ent.update(cx, |this, cx| {
                            if close_overflow_menu {
                                this.stage_action_menu_open = false;
                            }
                            this.switch_flow_to_scratch(cx);
                        });
                    }
                })),
        );
    }

    if let Some(root) = cur_root.clone() {
        for (idx, (slug, title)) in changes_with_titles.iter().enumerate() {
            let title = title.clone();
            if !matches_query(&format!("{title} {slug}")) {
                continue;
            }
            let checked = cfg.mode != FlowMode::Scratch
                && cfg.active_change.as_deref() == Some(slug.as_str());
            let r_clone = root.clone();
            let c_clone = slug.clone();
            let w_c = app_weak.clone();
            let show_slug = title != *slug;
            list_col = list_col.child(
                h_flex()
                    .id(SharedString::from(format!("{prefix_id}-chg-{idx}")))
                    .px_2()
                    .py_1()
                    .gap_1p5()
                    .items_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .bg(if checked { tokens.row_active } else { theme.transparent })
                    .hover(move |s| {
                        s.bg(if checked { tokens.row_active } else { tokens.row_hover })
                    })
                    .child(
                        Icon::new(if checked {
                            LucideIcon::Check
                        } else {
                            LucideIcon::BookOpen
                        })
                        .size(px(12.))
                        .text_color(if checked { theme.primary } else { theme.muted_foreground }),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(if checked { theme.primary } else { theme.foreground })
                                    .child(title),
                            )
                            .when(show_slug, |el| {
                                el.child(
                                    div()
                                        .truncate()
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(slug.clone()),
                                )
                            }),
                    )
                    .on_click(cx.listener(move |state, _, window, cx| {
                        state.dismiss(window, cx);
                        if let Some(ent) = w_c.upgrade() {
                            ent.update(cx, |this, cx| {
                                if close_overflow_menu {
                                    this.stage_action_menu_open = false;
                                }
                                this.switch_flow_to_change(
                                    r_clone.clone(),
                                    None,
                                    c_clone.clone(),
                                    cx,
                                );
                            });
                        }
                    })),
            );
        }
    }

    for (idx, bc) in branch_changes.iter().enumerate() {
        let title = if bc.summary_hint.trim().is_empty() {
            bc.slug.clone()
        } else {
            bc.summary_hint.clone()
        };
        let src_branch = bc.source_branch.clone().unwrap_or_default();
        if !matches_query(&format!("{title} {} {src_branch}", bc.slug)) {
            continue;
        }
        let r_clone = bc.spec_root.clone();
        let c_clone = bc.slug.clone();
        let w_b = app_weak.clone();
        list_col = list_col.child(
            h_flex()
                .id(SharedString::from(format!("{prefix_id}-bchg-{idx}")))
                .px_2()
                .py_1()
                .gap_1p5()
                .items_center()
                .rounded(px(4.))
                .cursor_pointer()
                .hover(move |s| s.bg(tokens.row_hover))
                .child(
                    Icon::new(LucideIcon::GitBranch)
                        .size(px(12.))
                        .text_color(theme.muted_foreground),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .child(div().truncate().text_xs().text_color(theme.foreground).child(title))
                        .child(
                            div()
                                .truncate()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(if src_branch.is_empty() {
                                    bc.slug.clone()
                                } else {
                                    format!("{} · {src_branch}", bc.slug)
                                }),
                        ),
                )
                .on_click(cx.listener(move |state, _, window, cx| {
                    state.dismiss(window, cx);
                    if let Some(ent) = w_b.upgrade() {
                        ent.update(cx, |this, cx| {
                            if close_overflow_menu {
                                this.stage_action_menu_open = false;
                            }
                            this.switch_flow_to_branch_change(
                                r_clone.clone(),
                                c_clone.clone(),
                                src_branch.clone(),
                                cx,
                            );
                        });
                    }
                })),
        );
    }

    if changes_with_titles.is_empty() && branch_changes.is_empty() {
        list_col = list_col.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if openspec_loading {
                    "正在加载变更列表…"
                } else {
                    "暂无可用 OpenSpec 变更"
                }),
        );
    }

    v_flex()
        .w_full()
        .gap_1()
        .child(search_bar)
        .child(list_col)
        .into_any_element()
}

pub fn render_board_view(
    app: &mut ArbiterApp,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let Some(ws_id) = app.active_workspace_id else {
        return v_flex()
            .flex_1()
            .h_full()
            .items_center()
            .justify_center()
            .child(ui_tokens::empty_state_view(
                LucideIcon::Kanban,
                "请先选择工作区",
                "选择工作区后查看",
                &theme,
            ))
            .into_any_element();
    };

    let cfg = app.hub.workspace_flow_config(ws_id);
    let overlay = app.hub.flow_get_overlay(ws_id);
    let tasks = app.active_flow_tasks(ws_id);
    let snap = app
        .openspec_snapshot
        .as_ref()
        .filter(|_| app.openspec_snapshot_ws_id == Some(ws_id))
        .cloned();
    let cur_sub_view = app.active_board_sub_view();
    let accent = ui_tokens::accent_primary(&theme);
    let tokens = ui_tokens::UiTokens::from_theme(&theme);

    let has_active_change = cfg.mode != FlowMode::Scratch && cfg.active_change.is_some();
    let loading_snapshot = app.openspec_loading && snap.is_none();
    let prop_path = snap
        .as_ref()
        .and_then(|s| Some((s.spec_root.as_ref()?, s.selected_change.as_ref()?)))
        .or_else(|| {
            has_active_change
                .then_some(())
                .and_then(|_| Some((cfg.spec_root.as_ref()?, cfg.active_change.as_ref()?)))
        })
        .map(|(root, slug)| resolve_proposal_path(root, slug, snap.as_ref()));
    let proposal_content = prop_path
        .as_ref()
        .filter(|p| p.is_file())
        .and_then(|p| fs::read_to_string(p).ok())
        .unwrap_or_default();
    let prop_exists_nonempty = !proposal_content.trim().is_empty();
    let disk_ver = if prop_exists_nonempty {
        parse_proposal_version_header(&proposal_content).version
    } else {
        0
    };
    let proposal_ver = if prop_exists_nonempty {
        overlay.proposal_version.max(disk_ver).max(1)
    } else {
        overlay.proposal_version
    };
    let _ = proposal_ver;

    let ready_discovery_id = app.board_discovery_history.get(&ws_id).and_then(|list| {
        list.iter()
            .find(|r| r.promoted_change.is_none() && r.status == "ready")
            .map(|r| r.id.clone())
    });
    let has_unpromoted_discovery = app
        .board_discovery_history
        .get(&ws_id)
        .is_some_and(|list| list.iter().any(|r| r.promoted_change.is_none()));

    let has_existing_plan = snap
        .as_ref()
        .is_some_and(|s| s.artifacts.iter().any(|a| a.id != "proposal" && a.exists));
    let has_tasks_doc = snap
        .as_ref()
        .is_some_and(|s| s.artifacts.iter().any(|a| a.id == "tasks" && a.exists))
        || !tasks.is_empty();

    let ds = app.active_board_dispatch_state();
    let active_phase = ds.and_then(|d| d.active_phase.as_deref());
    let req_ds = app.active_board_req_dispatch_state();
    let req_active_phase = req_ds.and_then(|d| d.active_phase.as_deref());
    let apply_ds = app.active_board_apply_dispatch_state();
    let apply_active = apply_ds.is_some_and(|d| d.active_phase.as_deref() == Some("apply"));

    let cur_design_ver = critic_version(&overlay);
    let critic_ok = is_critic_ok(&overlay, cur_design_ver);
    let critic_running = active_phase == Some("critic");
    let finalizing_proposal = req_active_phase == Some("proposal_finalize");
    let plan_generating = matches!(
        active_phase,
        Some(
            "plan_bundle"
                | "incremental_recompute"
                | "design"
                | "specs"
                | "tasks"
                | "test-plan"
                | "overall-design"
        )
    );
    let all_auto_tasks_done = !tasks.is_empty()
        && tasks
            .iter()
            .all(|t| t.status == SwarmTaskStatus::Done || is_manual_acceptance_task(t));
    let all_tasks_including_manual_done =
        !tasks.is_empty() && tasks.iter().all(|t| t.status == SwarmTaskStatus::Done);

    let deliver_count = app.deliver_pending_repo_count();
    let already_archived = app.is_workspace_archive_completed(&overlay, &cfg);
    let archive_ready_hint = is_archive_ready_hint(
        &tasks,
        &overlay.bugs,
        deliver_count,
        has_active_change,
        already_archived,
    );

    // 左侧：5 个纯文字主 Tab（需求 | 方案 | 开发 | BUG | 交付），激活项 2px 底线，非激活项仅在活跃派发时渲染 6px 微点
    let tab_specs: [(BoardSubView, &'static str, &'static str, Option<&'static str>); 4] = [
        (
            BoardSubView::Requirement,
            "board-tab-req",
            "需求",
            match req_active_phase {
                Some("amend_explore") => Some("探索中"),
                Some("proposal_finalize" | "proposal") => Some("定稿中"),
                _ => None,
            },
        ),
        (
            BoardSubView::Design,
            "board-tab-design",
            "方案",
            match active_phase {
                Some("critic") => Some("挑刺中"),
                Some("incremental_recompute") => Some("同步中"),
                Some("plan_bundle" | "design" | "specs" | "tasks" | "test-plan" | "overall-design") => {
                    Some("生成中")
                }
                _ => None,
            },
        ),
        (
            BoardSubView::Tasks,
            "board-tab-tasks",
            "开发",
            apply_active.then_some("执行中"),
        ),
        (BoardSubView::Bugs, "board-tab-bugs", "BUG", None),
    ];

    let mut tabs_row = h_flex().h_full().items_center().gap_1();
    for (view, id, label, dispatch_tip) in tab_specs {
        let active = cur_sub_view == view;
        let show_dot = !active && dispatch_tip.is_some();
        let mut tab = h_flex()
            .id(id)
            .h_full()
            .px_3()
            .gap_1p5()
            .items_center()
            .cursor_pointer()
            .border_b_2()
            .border_color(if active { accent } else { theme.transparent })
            .hover(|s| s.bg(tokens.row_hover))
            .child(
                div()
                    .text_sm()
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if active {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .child(label),
            )
            .when(show_dot, |el| {
                el.child(div().w(px(6.)).h(px(6.)).rounded_full().bg(accent))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.active_board_sub_view() != view {
                    this.set_active_board_sub_view(view);
                    if view == BoardSubView::Design {
                        this.check_external_proposal_drift(false, cx);
                    }
                    cx.notify();
                }
            }));
        if let Some(tip) = dispatch_tip.filter(|_| show_dot) {
            tab = tab.tooltip(move |window, cx| Tooltip::new(tip).build(window, cx));
        }
        tabs_row = tabs_row.child(tab);
    }

    let deliver_active = cur_sub_view == BoardSubView::Deliver;
    let deliver_label = if archive_ready_hint || deliver_count == 0 {
        "交付".to_string()
    } else {
        format!("交付 ({deliver_count})")
    };
    let deliver_tip = if archive_ready_hint {
        "全部任务已完成且无待交付变动，点击进入交付归档"
    } else {
        "切换至交付视图 (⌘D)"
    };
    let deliver_tab = h_flex()
        .id("board-tab-deliver")
        .h_full()
        .px_3()
        .gap_1p5()
        .items_center()
        .cursor_pointer()
        .border_b_2()
        .border_color(if deliver_active {
            accent
        } else {
            theme.transparent
        })
        .hover(|s| s.bg(tokens.row_hover))
        .child(
            div()
                .text_sm()
                .font_weight(if deliver_active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if deliver_active {
                    theme.foreground
                } else {
                    theme.muted_foreground
                })
                .child(deliver_label),
        )
        .when(archive_ready_hint, |el| {
            el.child(
                h_flex()
                    .h(px(18.))
                    .px_1p5()
                    .gap_1()
                    .items_center()
                    .rounded(px(ui_tokens::RADIUS_SM))
                    .border_1()
                    .border_color(tokens.success.border)
                    .bg(tokens.success.bg)
                    .child(
                        Icon::new(LucideIcon::Check)
                            .size(px(11.))
                            .text_color(tokens.success.fg),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tokens.success.fg)
                            .child("可归档"),
                    ),
            )
        })
        .tooltip(move |window, cx| Tooltip::new(deliver_tip).build(window, cx))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.open_deliver_board_view(archive_ready_hint, cx);
        }));
    tabs_row = tabs_row.child(deliver_tab);

    // 右侧控件 1：[唯一主 CTA]
    let primary_cta: Option<AnyElement> = match cur_sub_view {
        BoardSubView::Requirement => {
            let req_subtab = app
                .board_req_subtab
                .get(&ws_id)
                .copied()
                .unwrap_or_default();
            if req_subtab == ReqSubTab::Discovery {
                Some(
                    Button::new("board-primary-req-incubate")
                        .primary()
                        .with_size(Size::XSmall)
                        .label("新建孵化")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_new_req_modal(
                                NewRequirementMode::Incubate,
                                window,
                                cx,
                            );
                        }))
                        .into_any_element(),
                )
            } else if !has_active_change {
                if let Some(rid) = ready_discovery_id.clone() {
                    Some(
                        Button::new("board-primary-req-finalize")
                            .primary()
                            .with_size(Size::XSmall)
                            .label("定稿需求")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.quick_promote_discovery_now(&rid, window, cx);
                            }))
                            .into_any_element(),
                    )
                } else {
                    Some(
                        Button::new("board-primary-req-new")
                            .primary()
                            .with_size(Size::XSmall)
                            .label("新建需求")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_new_req_modal(
                                    NewRequirementMode::Incubate,
                                    window,
                                    cx,
                                );
                            }))
                            .into_any_element(),
                    )
                }
            } else if !prop_exists_nonempty {
                Some(
                    Button::new("board-primary-req-finalize")
                        .primary()
                        .with_size(Size::XSmall)
                        .label("定稿需求")
                        .disabled(loading_snapshot || finalizing_proposal)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.finalize_discovery_to_proposal(None, window, cx);
                        }))
                        .into_any_element(),
                )
            } else {
                Some(
                    Button::new("board-primary-req-update")
                        .primary()
                        .with_size(Size::XSmall)
                        .label("更新需求")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_amend_requirement_modal(window, cx);
                        }))
                        .into_any_element(),
                )
            }
        }
        BoardSubView::Design => {
            if !has_existing_plan {
                Some(
                    Button::new("board-primary-design-gen-plan")
                        .primary()
                        .with_size(Size::XSmall)
                        .label("生成方案")
                        .disabled(!has_active_change || loading_snapshot || plan_generating)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.dispatch_openspec_plan_bundle(window, cx);
                        }))
                        .into_any_element(),
                )
            } else if !critic_ok {
                let is_cur_block = overlay.design_critic_verdict.as_ref().is_some_and(|v| {
                    v.outcome == CriticOutcome::Block
                        && v.version == cur_design_ver
                        && (overlay.design_revision == 0
                            || v.design_revision == overlay.design_revision)
                });
                let replan_in_flight = app.auto_replan_in_flight.contains(&ws_id);
                if is_cur_block {
                    Some(
                        Button::new("board-primary-design-revise")
                            .primary()
                            .with_size(Size::XSmall)
                            .label("修订方案")
                            .disabled(!has_active_change || critic_running || plan_generating || replan_in_flight)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.dispatch_critic_block_revision(ws_id, false, Some(window), cx);
                            }))
                            .into_any_element(),
                    )
                } else {
                    Some(
                        Button::new("board-primary-design-critic")
                            .primary()
                            .with_size(Size::XSmall)
                            .label("方案挑刺")
                            .disabled(!has_active_change || critic_running || plan_generating || replan_in_flight)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.board_dispatch_design_critic(window, cx);
                            }))
                            .into_any_element(),
                    )
                }
            } else {
                Some(
                    Button::new("board-primary-design-gen-tasks")
                        .primary()
                        .with_size(Size::XSmall)
                        .label("生成开发")
                        .disabled(!has_active_change || plan_generating)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if !has_tasks_doc {
                                this.dispatch_openspec_plan_bundle(window, cx);
                            } else {
                                this.record_stage_flow_event(
                                    "design",
                                    4,
                                    1,
                                    StageFlowKind::Advance,
                                    "方案已就绪，进入开发",
                                    cx,
                                );
                                this.set_active_board_sub_view(BoardSubView::Tasks);
                                cx.notify();
                            }
                        }))
                        .into_any_element(),
                )
            }
        }
        BoardSubView::Tasks => {
            let needs_change_bind = cfg.mode != FlowMode::Scratch && cfg.active_change.is_none();
            if needs_change_bind {
                None
            } else {
                Some(
                    Button::new("board-primary-tasks-run")
                        .primary()
                        .with_size(Size::XSmall)
                        .label("开始执行")
                        .disabled(all_auto_tasks_done)
                        .tooltip(if all_tasks_including_manual_done {
                            "全部任务已完成，可切至「交付」页归档收尾"
                        } else if all_auto_tasks_done {
                            "研发任务已全部完成，尚有人工验收任务待手动确认"
                        } else {
                            "按前置依赖自动并发调度就绪任务"
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.board_dispatch_parallel_apply(window, cx);
                        }))
                        .into_any_element(),
                )
            }
        }
        BoardSubView::Bugs => Some(
            Button::new("board-primary-bugs-new")
                .primary()
                .with_size(Size::XSmall)
                .label("提 Bug")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_bug_modal(window, cx);
                }))
                .into_any_element(),
        ),
        BoardSubView::Deliver => Some(
            Button::new("board-primary-deliver-refresh")
                .secondary()
                .with_size(Size::XSmall)
                .icon(LucideIcon::RefreshCw)
                .label("刷新状态")
                .tooltip("刷新待交付变动与 OpenSpec 变更快照")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.refresh_diffs(cx);
                    this.refresh_openspec_snapshot(cx);
                }))
                .into_any_element(),
        ),
    };

    // 右侧控件 2：[···] 收口菜单
    let w_menu_open = cx.weak_entity();
    let w_menu_act = cx.weak_entity();
    let tasks_any_started = tasks.iter().any(|t| t.status != SwarmTaskStatus::Todo);
    let current_change_label = match cfg.mode {
        FlowMode::Scratch => "临时任务 (Scratch)".to_string(),
        FlowMode::Quick | FlowMode::SpecDriven => cfg
            .active_change
            .as_deref()
            .map(|slug| app.resolve_change_display_title(cfg.spec_root.as_deref(), slug))
            .unwrap_or_else(|| "未绑定变更".to_string()),
    };

    let overflow_menu = Popover::new("board-overflow-menu-popover")
        .anchor(Anchor::TopRight)
        .p_2()
        .w(px(340.))
        .open(app.stage_action_menu_open)
        .on_open_change(move |open, _, cx| {
            let next = *open;
            if let Some(ent) = w_menu_open.upgrade() {
                ent.update(cx, |this, cx| {
                    if next {
                        this.refresh_openspec_snapshot(cx);
                    }
                    if this.stage_action_menu_open != next {
                        this.stage_action_menu_open = next;
                        cx.notify();
                    }
                });
            }
        })
        .trigger(
            Button::new("board-overflow-menu-trigger")
                .ghost()
                .with_size(Size::XSmall)
                .icon(LucideIcon::Ellipsis)
                .tooltip("阶段路由、切换变更与更多操作"),
        )
        .content(move |_, _, cx| {
            let theme = cx.theme().clone();
            let Some(ent) = w_menu_act.upgrade() else {
                return div().into_any_element();
            };
            let app_ref = ent.read(cx);
            let cfg_now = app_ref.hub.workspace_flow_config(ws_id);
            let overlay_now = app_ref.hub.flow_get_overlay(ws_id);
            let snap_now = app_ref
                .openspec_snapshot
                .as_ref()
                .filter(|_| app_ref.openspec_snapshot_ws_id == Some(ws_id))
                .cloned();
            let session_choice = app_ref.board_dispatch_session_for(ws_id);
            let ws_override = cfg_now.stage_agent_routes.is_some();
            let effective_routes = app_ref.hub.effective_stage_agent_routes(ws_id);
            let history_expanded = app_ref.stage_history_expanded;
            let history_len = overlay_now.stage_history.len();
            let session_selector_el = (cur_sub_view == BoardSubView::Requirement).then(|| {
                render_board_session_selector_weak(
                    "board-overflow-session-selector",
                    Size::XSmall,
                    app_ref,
                    ws_id,
                    StageSlot::Planning,
                    Some(REQUIREMENT_PHASE_TAG),
                    &session_choice,
                    move |this, ch, cx| {
                        this.set_board_dispatch_session(ws_id, ch, cx);
                    },
                    w_menu_act.clone(),
                )
            });
            let picker_input =
                ChangePickerInput::from_app(app_ref, cfg_now.clone(), snap_now.as_ref());

            let mut col = v_flex()
                .id("board-overflow-menu-scroll")
                .w_full()
                .max_h(px(520.))
                .overflow_y_scroll()
                .gap_1p5();

            // 1. 阶段路由与派发会话
            let w_cli = w_menu_act.clone();
            let w_reset = w_menu_act.clone();
            col = col.child(
                v_flex()
                    .w_full()
                    .gap_1()
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.muted_foreground)
                                    .child(if ws_override {
                                        "阶段路由 (工作区覆写)"
                                    } else {
                                        "阶段路由 (跟随全局)"
                                    }),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .when(ws_override, |el| {
                                        el.child(
                                            Button::new("board-overflow-route-reset")
                                                .ghost()
                                                .with_size(Size::XSmall)
                                                .label("恢复全局")
                                                .on_click(move |_, window, cx| {
                                                    if let Some(ent) = w_reset.upgrade() {
                                                        ent.update(cx, |this, cx| {
                                                            this.reset_ws_stage_routes_to_global(
                                                                ws_id, window, cx,
                                                            );
                                                        });
                                                    }
                                                }),
                                        )
                                    })
                                    .child(
                                        Button::new("board-overflow-route-settings")
                                            .ghost()
                                            .with_size(Size::XSmall)
                                            .icon(LucideIcon::Settings)
                                            .label("设置")
                                            .on_click(move |_, window, cx| {
                                                if let Some(ent) = w_cli.upgrade() {
                                                    ent.update(cx, |this, cx| {
                                                        this.stage_action_menu_open = false;
                                                        this.open_cli_settings(window, cx);
                                                    });
                                                }
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "规划: {} · 挑刺: {} · 实施: {}",
                                effective_routes
                                    .planning
                                    .provider_id
                                    .as_deref()
                                    .unwrap_or("默认"),
                                effective_routes
                                    .critic
                                    .provider_id
                                    .as_deref()
                                    .unwrap_or("默认"),
                                effective_routes
                                    .implement
                                    .provider_id
                                    .as_deref()
                                    .unwrap_or("默认"),
                            )),
                    )
                    .when_some(session_selector_el, |el, sel| el.child(sel))
                    .child({
                        let mut pre_compact_btns = h_flex().items_center().gap_1();
                        for slot in StageSlot::ALL {
                            let slot_label = match slot {
                                StageSlot::Planning => "规划",
                                StageSlot::Critic => "挑刺",
                                StageSlot::Implement => "实施",
                            };
                            let enabled = effective_routes.slot(slot).pre_compact_on_reuse;
                            let w_pre_compact = w_menu_act.clone();
                            let btn = Button::new(SharedString::from(format!(
                                "board-overflow-pre-compact-{}",
                                slot.as_tag()
                            )))
                            .with_size(Size::XSmall)
                            .label(slot_label)
                            .tooltip("复用同阶段空闲会话前先发送原生压缩命令（点击独立覆写工作区设置；Critic 含自动复用代码审查）")
                            .on_click(move |_, _, cx| {
                                if let Some(ent) = w_pre_compact.upgrade() {
                                    ent.update(cx, |this, cx| {
                                        this.toggle_ws_stage_slot_pre_compact(ws_id, slot, cx);
                                    });
                                }
                            });
                            let btn = if enabled {
                                btn.icon(LucideIcon::Check).primary()
                            } else {
                                btn.secondary()
                            };
                            pre_compact_btns = pre_compact_btns.child(btn);
                        }
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_1()
                            .flex_wrap()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("复用前压缩:"),
                            )
                            .child(pre_compact_btns)
                    }),
            );

            // 2. 同工作空间改绑变更
            col = col
                .child(div().h(px(1.)).bg(theme.border.opacity(0.6)))
                .child(
                    v_flex()
                        .w_full()
                        .gap_1()
                        .child(
                            h_flex()
                                .w_full()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.muted_foreground)
                                        .child("切换 / 绑定变更"),
                                )
                                .child(
                                    div()
                                        .max_w(px(180.))
                                        .truncate()
                                        .text_xs()
                                        .text_color(theme.foreground)
                                        .child(current_change_label.clone()),
                                ),
                        )
                        .child(render_change_picker_body(
                            picker_input,
                            "board-overflow-chg",
                            true,
                            w_menu_act.clone(),
                            cx,
                        )),
                );

            // 3. 常用收口动作
            col = col.child(div().h(px(1.)).bg(theme.border.opacity(0.6)));

            let w_new = w_menu_act.clone();
            col = col.child(
                menu_action_row(
                    "board-overflow-new-req",
                    LucideIcon::Plus,
                    "新建需求",
                    None,
                    false,
                    &theme,
                )
                .on_click(cx.listener(move |state, _, window, cx| {
                    state.dismiss(window, cx);
                    if let Some(ent) = w_new.upgrade() {
                        ent.update(cx, |this, cx| {
                            this.stage_action_menu_open = false;
                            this.open_new_req_modal(NewRequirementMode::Incubate, window, cx);
                        });
                    }
                })),
            );

            if has_active_change {
                let w_val = w_menu_act.clone();
                col = col.child(
                    menu_action_row(
                        "board-overflow-validate",
                        LucideIcon::FileCheck,
                        "重新校验",
                        None,
                        false,
                        &theme,
                    )
                    .on_click(cx.listener(move |state, _, window, cx| {
                        state.dismiss(window, cx);
                        if let Some(ent) = w_val.upgrade() {
                            ent.update(cx, |this, cx| {
                                this.stage_action_menu_open = false;
                                this.validate_openspec_action(cx);
                            });
                        }
                    })),
                );
            }

            if cur_sub_view == BoardSubView::Design
                && has_active_change
                && (overlay_now.design_revision > 0
                    || overlay_now.design_synced_version > 0
                    || has_existing_plan)
            {
                let w_dirty = w_menu_act.clone();
                col = col.child(
                    menu_action_row(
                        "board-overflow-rollback-dirty",
                        LucideIcon::Undo2,
                        "撤销标脏",
                        None,
                        false,
                        &theme,
                    )
                    .on_click(cx.listener(move |state, _, window, cx| {
                        state.dismiss(window, cx);
                        if let Some(ent) = w_dirty.upgrade() {
                            ent.update(cx, |this, cx| {
                                this.stage_action_menu_open = false;
                                this.rollback_design_mark_dirty(cx);
                            });
                        }
                    })),
                );
            }

            if has_active_change && overlay_now.proposal_baseline.is_some() {
                let w_restore = w_menu_act.clone();
                col = col.child(
                    menu_action_row(
                        "board-overflow-restore-baseline",
                        LucideIcon::RotateCcw,
                        "恢复基线",
                        None,
                        false,
                        &theme,
                    )
                    .on_click(cx.listener(move |state, _, window, cx| {
                        state.dismiss(window, cx);
                        if let Some(ent) = w_restore.upgrade() {
                            ent.update(cx, |this, cx| {
                                this.stage_action_menu_open = false;
                                this.open_baseline_restore_confirm(cx);
                            });
                        }
                    })),
                );
            }

            if cur_sub_view == BoardSubView::Design && has_active_change && has_existing_plan {
                let w_regen = w_menu_act.clone();
                col = col.child(
                    menu_action_row(
                        "board-overflow-regen-design",
                        LucideIcon::RotateCw,
                        "重写方案",
                        tasks_any_started.then(|| "需确认".to_string()),
                        true,
                        &theme,
                    )
                    .on_click(cx.listener(move |state, _, window, cx| {
                        state.dismiss(window, cx);
                        if let Some(ent) = w_regen.upgrade() {
                            ent.update(cx, |this, cx| {
                                this.stage_action_menu_open = false;
                                if tasks_any_started {
                                    this.show_full_regenerate_confirm_modal = true;
                                    cx.notify();
                                } else {
                                    this.dispatch_openspec_plan_bundle(window, cx);
                                }
                            });
                        }
                    })),
                );
            }

            let w_hist = w_menu_act.clone();
            col = col.child(
                menu_action_row(
                    "board-overflow-history",
                    LucideIcon::Clock,
                    if history_expanded {
                        "收起流转历史"
                    } else {
                        "流转历史"
                    },
                    (history_len > 0).then(|| history_len.to_string()),
                    false,
                    &theme,
                )
                .on_click(move |_, _, cx| {
                    if let Some(ent) = w_hist.upgrade() {
                        ent.update(cx, |this, cx| {
                            this.stage_history_expanded = !this.stage_history_expanded;
                            cx.notify();
                        });
                    }
                }),
            );

            if history_expanded {
                let mut hist_col = v_flex()
                    .w_full()
                    .pl_2()
                    .gap_1()
                    .border_l_1()
                    .border_color(theme.border);
                if overlay_now.stage_history.is_empty() {
                    hist_col = hist_col.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("暂无流转记录"),
                    );
                } else {
                    for ev in overlay_now.stage_history.iter().rev().take(10) {
                        hist_col = hist_col.child(
                            h_flex()
                                .w_full()
                                .justify_between()
                                .gap_1()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .truncate()
                                        .text_xs()
                                        .text_color(theme.foreground)
                                        .child(ev.note.clone()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(format_flow_ts(ev.timestamp)),
                                ),
                        );
                    }
                }
                col = col.child(hist_col);
            }

            col.into_any_element()
        });

    let top_bar = h_flex()
        .w_full()
        .h(px(ui_tokens::STAGE_BAR_H))
        .flex_shrink_0()
        .px_3()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(theme.border)
        .bg(ui_tokens::surface_main(&theme))
        .child(tabs_row)
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .when_some(primary_cta, |el, cta| el.child(cta))
                .child(overflow_menu),
        );

    let main_body: AnyElement = if cfg.mode != FlowMode::Scratch
        && cfg.active_change.is_none()
        && cur_sub_view != BoardSubView::Deliver
        && (cur_sub_view != BoardSubView::Requirement || !has_unpromoted_discovery)
    {
        let w_bind = cx.weak_entity();
        let bind_popover = Popover::new("board-empty-bind-change-popover")
            .anchor(Anchor::TopLeft)
            .p_2()
            .w(px(340.))
            .on_open_change(move |open, _, cx| {
                if *open {
                    if let Some(ent) = w_bind.upgrade() {
                        ent.update(cx, |this, cx| {
                            this.refresh_openspec_snapshot(cx);
                        });
                    }
                }
            })
            .trigger(
                Button::new("board-empty-bind-change-btn")
                    .secondary()
                    .with_size(Size::Small)
                    .icon(LucideIcon::BookOpen)
                    .label("绑定变更"),
            )
            .content({
                let w_c = cx.weak_entity();
                move |_, _, cx| {
                    let Some(ent) = w_c.upgrade() else {
                        return div().into_any_element();
                    };
                    let app_ref = ent.read(cx);
                    let cfg_now = app_ref.hub.workspace_flow_config(ws_id);
                    let snap_now = app_ref
                        .openspec_snapshot
                        .as_ref()
                        .filter(|_| app_ref.openspec_snapshot_ws_id == Some(ws_id))
                        .cloned();
                    let picker_input =
                        ChangePickerInput::from_app(app_ref, cfg_now, snap_now.as_ref());
                    render_change_picker_body(
                        picker_input,
                        "board-empty-bind",
                        false,
                        w_c.clone(),
                        cx,
                    )
                }
            });

        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(ui_tokens::empty_state_view(
                LucideIcon::BookOpen,
                "当前工作区未绑定变更",
                "",
                &theme,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(bind_popover),
            )
            .into_any_element()
    } else {
        match cur_sub_view {
            BoardSubView::Requirement => req_view::render_req_view(app, window, cx),
            BoardSubView::Design => design_view::render_design_view(app, window, cx),
            BoardSubView::Tasks => tasks_view::render_tasks_view(app, window, cx),
            BoardSubView::Bugs => bugs_view::render_bugs_view(app, window, cx),
            BoardSubView::Deliver => deliver_drawer::render_deliver_view(app, window, cx),
        }
    };

    let precheck_banner: Option<AnyElement> = app
        .plan_precheck_prompt
        .clone()
        .filter(|prompt| prompt.ws_id == ws_id)
        .map(|prompt| {
            let mut candidates_row = h_flex().flex_wrap().gap_1p5().items_center();
            for (idx, c) in prompt.candidates.iter().enumerate() {
                let checked = prompt.selected_repos.contains(&c.name);
                let repo_name = c.name.clone();
                candidates_row = candidates_row.child(
                    h_flex()
                        .id(("board-plan-precheck-cand", idx))
                        .px_2()
                        .py_1()
                        .gap_1p5()
                        .items_center()
                        .rounded(px(ui_tokens::RADIUS_SM))
                        .border_1()
                        .cursor_pointer()
                        .bg(if checked {
                            tokens.accent_soft
                        } else {
                            tokens.surface_elevated
                        })
                        .border_color(if checked {
                            theme.primary
                        } else {
                            tokens.border_default
                        })
                        .hover(move |s| s.bg(tokens.row_hover))
                        .child(crate::modals::render_modern_checkbox(checked, &theme))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(c.name.clone()),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_plan_precheck_candidate(ws_id, repo_name.clone(), cx);
                        })),
                );
            }

            v_flex()
                .id("board-plan-precheck-banner")
                .w_full()
                .flex_shrink_0()
                .px_3()
                .py_2()
                .gap_2()
                .bg(tokens.warning.bg)
                .border_b_1()
                .border_color(tokens.warning.border)
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w(px(0.))
                                .gap_1p5()
                                .items_center()
                                .child(
                                    Icon::new(LucideIcon::TriangleAlert)
                                        .size(px(14.))
                                        .text_color(tokens.warning.fg),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(tokens.warning.fg)
                                        .truncate()
                                        .child("规划前仓库预检：发现未挂载的候选业务仓"),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    Button::new("board-plan-precheck-mount")
                                        .primary()
                                        .with_size(Size::XSmall)
                                        .label("挂载并生成")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.confirm_plan_precheck_mount_and_continue(
                                                window, cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new("board-plan-precheck-skip")
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .label("跳过继续")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.ignore_plan_precheck_and_continue(window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("board-plan-precheck-cancel")
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .label("取消")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_plan_precheck(cx);
                                        })),
                                ),
                        ),
                )
                .child(candidates_row)
                .into_any_element()
        });

    let shared_repo_banner = render_shared_physical_repo_compact_banner(
        "board-shared-physical-repo-banner",
        &tokens,
    );

    v_flex()
        .flex_1()
        .h_full()
        .overflow_hidden()
        .bg(theme.background)
        .child(top_bar)
        .when_some(shared_repo_banner, |el, banner| el.child(banner))
        .when_some(precheck_banner, |el, banner| el.child(banner))
        .child(div().flex_1().overflow_hidden().child(main_body))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use arbiter_swarm::{flow::ArchiveSource, StageFlowEvent};

    fn make_task(key: &str, title: &str, status: SwarmTaskStatus) -> FlowTask {
        serde_json::from_value(serde_json::json!({
            "key": key,
            "title": title,
            "status": status,
        }))
        .unwrap()
    }

    fn make_bug(id: u32, closed_at: Option<i64>) -> BugRecord {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "title": format!("bug-{id}"),
            "created_at": 100,
            "doc_path": format!("bug-{id}.md"),
            "closed_at": closed_at,
        }))
        .unwrap()
    }

    fn make_stage_event(stage: &str, kind: StageFlowKind) -> StageFlowEvent {
        StageFlowEvent {
            timestamp: 100,
            stage: stage.to_string(),
            from_step: 3,
            to_step: 4,
            kind,
            actor: String::new(),
            note: String::new(),
            archive_source: (stage == "archive").then(|| ArchiveSource {
                spec_root: PathBuf::from("/spec-a"),
                change: "same-slug".to_string(),
            }),
        }
    }

    #[::core::prelude::v1::test]
    fn overlay_archived_checks_archive_advance_or_stage_deliver() {
        let mut cfg = WorkspaceFlowConfig {
            mode: FlowMode::SpecDriven,
            spec_root: Some(PathBuf::from("/spec-a")),
            active_change: Some("same-slug".to_string()),
            ..WorkspaceFlowConfig::default()
        };
        let mut overlay = FlowRuntimeOverlay::default();
        assert!(!is_overlay_archived(&overlay, &cfg));

        overlay
            .stage_history
            .push(make_stage_event("design", StageFlowKind::Advance));
        overlay
            .stage_history
            .push(make_stage_event("archive", StageFlowKind::Rollback));
        overlay
            .stage_history
            .push(make_stage_event("archive", StageFlowKind::Skip));
        assert!(!is_overlay_archived(&overlay, &cfg));

        let mut advance_overlay = FlowRuntimeOverlay::default();
        advance_overlay
            .stage_history
            .push(make_stage_event("archive", StageFlowKind::Advance));
        assert!(is_overlay_archived(&advance_overlay, &cfg));

        let mut deliver_overlay = FlowRuntimeOverlay::default();
        deliver_overlay
            .stage_history
            .push(make_stage_event("archive", StageFlowKind::StageDeliver));
        assert!(is_overlay_archived(&deliver_overlay, &cfg));

        cfg.spec_root = Some(PathBuf::from("/spec-b"));
        assert!(!is_overlay_archived(&advance_overlay, &cfg));
    }

    #[::core::prelude::v1::test]
    fn archive_ready_hint_covers_all_boundary_conditions() {
        let all_done_tasks = vec![
            make_task("1.1", "自动任务", SwarmTaskStatus::Done),
            make_task("9.1", "[人工验收] 手工确认", SwarmTaskStatus::Done),
        ];

        assert!(!is_archive_ready_hint(&[], &[], 0, true, false));

        let unfinished_auto = vec![make_task("1.1", "自动任务", SwarmTaskStatus::Doing)];
        assert!(!is_archive_ready_hint(&unfinished_auto, &[], 0, true, false));

        let unfinished_manual = vec![
            make_task("1.1", "自动任务", SwarmTaskStatus::Done),
            make_task("9.1", "[人工验收] 手工确认", SwarmTaskStatus::Todo),
        ];
        assert!(!is_archive_ready_hint(&unfinished_manual, &[], 0, true, false));

        let open_bugs = vec![make_bug(1, None)];
        assert!(!is_archive_ready_hint(&all_done_tasks, &open_bugs, 0, true, false));

        let closed_bugs = vec![make_bug(1, Some(200))];
        assert!(is_archive_ready_hint(&all_done_tasks, &closed_bugs, 0, true, false));

        assert!(!is_archive_ready_hint(&all_done_tasks, &[], 1, true, false));
        assert!(!is_archive_ready_hint(&all_done_tasks, &[], 0, false, false));
        assert!(!is_archive_ready_hint(&all_done_tasks, &[], 0, true, true));
        assert!(is_archive_ready_hint(&all_done_tasks, &[], 0, true, false));
    }
}
