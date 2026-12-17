use std::time::{SystemTime, UNIX_EPOCH};

use arbiter_plugin::{DiscoveredModel, detect_native_default_model};
use arbiter_swarm::{AgentState, StageSlot};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::state::{
    ArbiterApp, BoardSessionChoice, DISPATCH_IDLE_COOLDOWN_SECS, MainTab, OpenSpecDispatchState,
};
use crate::ui_tokens::{self, SemanticTone, UiTokens};

// ---------------------------------------------------------------------------
// 统一看板布局尺寸常量
// ---------------------------------------------------------------------------

#[allow(dead_code)]
pub(crate) const SUBBAR_H: f32 = 36.0;
#[allow(dead_code)]
pub(crate) const DRIFT_BANNER_H: f32 = 32.0;
#[allow(dead_code)]
pub(crate) const MASTER_LIST_W: f32 = 320.0;
#[allow(dead_code)]
pub(crate) const LIST_ROW_H: f32 = 40.0;

// ---------------------------------------------------------------------------
// 36px 无框纯文字二级子导航条
// ---------------------------------------------------------------------------

#[allow(dead_code)]
pub(crate) struct SubbarItem {
    pub id: ElementId,
    pub label: SharedString,
    pub active: bool,
    pub status_dot: Option<Hsla>,
    pub on_click: Box<dyn Fn(&mut ArbiterApp, &mut Window, &mut Context<ArbiterApp>) + 'static>,
}

impl SubbarItem {
    #[allow(dead_code)]
    pub(crate) fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        active: bool,
        on_click: impl Fn(&mut ArbiterApp, &mut Window, &mut Context<ArbiterApp>) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            active,
            status_dot: None,
            on_click: Box::new(on_click),
        }
    }
}

/// 36px 无框纯文字二级子导航条（左纯文字 Tab + 右侧可选单行轻状态槽位）
#[allow(dead_code)]
pub(crate) fn render_board_subbar(
    items: Vec<SubbarItem>,
    right_slot: Option<AnyElement>,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);
    let accent = ui_tokens::accent_primary(theme);
    let text_primary = tokens.text_primary;

    let mut tabs_row = h_flex().h_full().items_center().gap(px(18.0));
    for item in items {
        let on_click = item.on_click;
        let active = item.active;
        tabs_row = tabs_row.child(
            h_flex()
                .id(item.id)
                .h_full()
                .flex_shrink_0()
                .items_center()
                .px(px(2.0))
                .cursor_pointer()
                .text_xs()
                .whitespace_nowrap()
                .border_b_2()
                .when(active, |el| {
                    el.border_color(accent)
                        .text_color(accent)
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .when(!active, |el| {
                    el.border_color(theme.transparent)
                        .text_color(tokens.text_secondary)
                        .font_weight(FontWeight::MEDIUM)
                        .hover(move |s| s.text_color(text_primary))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    on_click(this, window, cx);
                }))
                .child(item.label)
                .when_some(item.status_dot, |el, color| {
                    el.gap_1p5().child(div().size(px(5.0)).rounded_full().bg(color))
                }),
        );
    }

    h_flex()
        .w_full()
        .h(px(SUBBAR_H))
        .flex_shrink_0()
        .px(px(16.0))
        .gap_3()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(tokens.border_default)
        .bg(ui_tokens::surface_main(theme))
        .child(tabs_row)
        .when_some(right_slot, |el, slot| {
            el.child(h_flex().flex_shrink_0().items_center().gap_2().child(slot))
        })
        .into_any_element()
}

// ---------------------------------------------------------------------------
// 32px 单行轻漂移/修订横幅
// ---------------------------------------------------------------------------

/// 32px 单行轻漂移/修订横幅（≤ 20 字结论 + 右侧 1 个 2–6 字行动按钮）
#[allow(dead_code)]
pub(crate) fn render_drift_banner(
    id: impl Into<SharedString>,
    tone: &SemanticTone,
    message: impl Into<SharedString>,
    action_label: impl Into<SharedString>,
    on_action: impl Fn(&mut ArbiterApp, &mut Window, &mut Context<ArbiterApp>) + 'static,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let id_str: SharedString = id.into();
    let action_id = SharedString::from(format!("{id_str}-action"));

    h_flex()
        .id(id_str)
        .w_full()
        .h(px(DRIFT_BANNER_H))
        .flex_shrink_0()
        .px(px(16.0))
        .gap_2()
        .items_center()
        .justify_between()
        .bg(tone.bg)
        .border_b_1()
        .border_color(tone.border)
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .gap(px(8.0))
                .items_center()
                .child(
                    Icon::new(LucideIcon::CircleAlert)
                        .size(px(13.0))
                        .text_color(tone.fg),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tone.fg)
                        .child(message.into()),
                ),
        )
        .child(
            Button::new(action_id)
                .secondary()
                .with_size(Size::XSmall)
                .label(action_label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    on_action(this, window, cx);
                })),
        )
        .into_any_element()
}

// ---------------------------------------------------------------------------
// 四阶段同构双栏容器骨架与 40px 紧凑清单行
// ---------------------------------------------------------------------------

/// 四阶段 100% 同构双栏容器骨架（左 320px 紧凑清单 + 右侧全高原地详情）
#[allow(dead_code)]
pub(crate) fn render_dual_pane_workspace(
    list_title: impl Into<SharedString>,
    list_header_extra: Option<AnyElement>,
    list_body: AnyElement,
    detail_pane: AnyElement,
    theme: &Theme,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);

    let left_pane = v_flex()
        .w(px(MASTER_LIST_W))
        .h_full()
        .flex_shrink_0()
        .overflow_hidden()
        .border_r_1()
        .border_color(tokens.border_default)
        .bg(ui_tokens::surface_sidebar(theme))
        .child(
            h_flex()
                .w_full()
                .h(px(SUBBAR_H))
                .flex_shrink_0()
                .px(px(12.0))
                .gap_2()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(tokens.border_subtle)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.text_secondary)
                        .child(list_title.into()),
                )
                .when_some(list_header_extra, |el, extra| {
                    el.child(h_flex().flex_shrink_0().items_center().gap_1().child(extra))
                }),
        )
        .child(
            v_flex()
                .id("board-dual-pane-master-list")
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_y_scroll()
                .child(list_body),
        );

    let right_pane = div()
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .overflow_hidden()
        .bg(ui_tokens::surface_main(theme))
        .child(detail_pane);

    h_flex()
        .w_full()
        .flex_1()
        .min_h(px(0.))
        .h_full()
        .overflow_hidden()
        .child(left_pane)
        .child(right_pane)
        .into_any_element()
}

/// 40px 紧凑左清单行（状态点 / 12px 等宽前缀 + 截断标题 + 右侧紧凑次信息）
#[allow(dead_code)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_compact_list_row(
    id: impl Into<ElementId>,
    selected: bool,
    dot_color: Option<Hsla>,
    mono_prefix: Option<SharedString>,
    title: impl Into<SharedString>,
    trailing: Option<AnyElement>,
    theme: &Theme,
    on_click: impl Fn(&mut ArbiterApp, &mut Window, &mut Context<ArbiterApp>) + 'static,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);
    let accent = ui_tokens::accent_primary(theme);
    let row_hover = tokens.row_hover;

    let mut row = h_flex()
        .id(id.into())
        .w_full()
        .h(px(LIST_ROW_H))
        .flex_shrink_0()
        .px(px(12.0))
        .gap(px(8.0))
        .items_center()
        .cursor_pointer()
        .border_l_2()
        .border_color(if selected { accent } else { theme.transparent })
        .bg(if selected {
            tokens.row_active
        } else {
            theme.transparent
        })
        .when(!selected, |el| el.hover(move |s| s.bg(row_hover)))
        .on_click(cx.listener(move |this, _, window, cx| {
            on_click(this, window, cx);
        }));

    if let Some(dot) = dot_color {
        row = row.child(
            div()
                .w(px(7.0))
                .h(px(7.0))
                .rounded_full()
                .flex_shrink_0()
                .bg(dot),
        );
    }

    if let Some(prefix) = mono_prefix {
        row = row.child(
            div()
                .flex_shrink_0()
                .font_family("Menlo")
                .text_size(px(12.0))
                .text_color(if selected { accent } else { tokens.text_muted })
                .child(prefix),
        );
    }

    row = row.child(
        div()
            .flex_1()
            .min_w(px(0.))
            .truncate()
            .text_xs()
            .font_weight(if selected {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::NORMAL
            })
            .text_color(tokens.text_primary)
            .child(title.into()),
    );

    if let Some(right) = trailing {
        row = row.child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(4.0))
                .text_xs()
                .text_color(tokens.text_muted)
                .child(right),
        );
    }

    row.into_any_element()
}

// ---------------------------------------------------------------------------
// 单行轻量活跃派发态状态条
// ---------------------------------------------------------------------------

#[allow(dead_code)]
fn dispatch_phase_short_label(phase: &str) -> &'static str {
    match phase {
        "amend_explore" => "影响分析中",
        "proposal_finalize" | "proposal" => "定稿需求",
        "critic" => "方案挑刺中",
        "plan_bundle" => "生成方案中",
        "incremental_recompute" => "增量同步中",
        "design" | "specs" | "tasks" | "test-plan" | "overall-design" => "生成方案中",
        "apply" => "并行开发中",
        "task" | "bug_fix" => "派发任务中",
        "triage" => "BUG 归因中",
        "bug_design" => "按 Bug 修订方案中",
        _ => "AI 处理中",
    }
}

/// 当前工作区是否存在任意阶段的活跃派发态（供全局单横幅互斥判断）
pub(crate) fn has_active_dispatch_bar(app: &ArbiterApp, ws_id: uuid::Uuid) -> bool {
    [
        app.board_apply_dispatch_state.get(&ws_id),
        app.board_req_dispatch_state.get(&ws_id),
        app.amend_finalize_dispatch_state.get(&ws_id),
        app.board_dispatch_state.get(&ws_id),
        app.board_bug_triage_dispatch.get(&ws_id),
    ]
    .into_iter()
    .flatten()
    .any(|ds| ds.active_phase.is_some())
}

/// 全局单行轻量派发条（覆盖需求 / 方案 / 开发 / BUG 全阶段，不限 `active_phase`）
pub(crate) fn render_global_dispatch_bar(
    app: &mut ArbiterApp,
    ws_id: uuid::Uuid,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> Option<AnyElement> {
    render_dispatch_bar(app, ws_id, None, theme, cx)
}

/// 单行轻量活跃派发态状态条（点击聚焦目标终端 `@agent`，右侧 `×` 手动清除，延续 `seen_busy` 与 15s 冷却防误清）
#[allow(dead_code)]
pub(crate) fn render_active_dispatch_bar(
    app: &mut ArbiterApp,
    ws_id: uuid::Uuid,
    target_phases: &[&str],
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> Option<AnyElement> {
    render_dispatch_bar(app, ws_id, Some(target_phases), theme, cx)
}

fn render_dispatch_bar(
    app: &mut ArbiterApp,
    ws_id: uuid::Uuid,
    target_phases: Option<&[&str]>,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> Option<AnyElement> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum DispatchSlotKind {
        Apply,
        Req,
        Finalize,
        Plan,
        Triage,
    }

    let terminals = app.hub.workspace_terminals(ws_id);

    let sync_seen_busy = |ds: &mut OpenSpecDispatchState| {
        if crate::state::dispatch_state_bound_term_busy_active(ds, &terminals) {
            ds.seen_busy = true;
        }
    };
    if let Some(ds) = app.board_dispatch_state.get_mut(&ws_id) {
        sync_seen_busy(ds);
    }
    if let Some(ds) = app.board_req_dispatch_state.get_mut(&ws_id) {
        sync_seen_busy(ds);
    }
    if let Some(ds) = app.amend_finalize_dispatch_state.get_mut(&ws_id) {
        sync_seen_busy(ds);
    }
    if let Some(ds) = app.board_apply_dispatch_state.get_mut(&ws_id) {
        sync_seen_busy(ds);
    }
    if let Some(ds) = app.board_bug_triage_dispatch.get_mut(&ws_id) {
        sync_seen_busy(ds);
    }

    let phase_allowed =
        |phase: &str| target_phases.is_none_or(|phases| phases.contains(&phase));
    // 新发起的派发可见：按最近一次派发（时间，单调派发序号）选取当前显示的派发，
    // 同秒派发以真实派发先后区分；跳转与关闭均绑定当前所显示的派发，其余槽位的活跃项保持不变。
    let ordered: [(DispatchSlotKind, Option<&OpenSpecDispatchState>); 5] = [
        (
            DispatchSlotKind::Apply,
            app.board_apply_dispatch_state.get(&ws_id),
        ),
        (
            DispatchSlotKind::Req,
            app.board_req_dispatch_state.get(&ws_id),
        ),
        (
            DispatchSlotKind::Finalize,
            app.amend_finalize_dispatch_state.get(&ws_id),
        ),
        (
            DispatchSlotKind::Plan,
            app.board_dispatch_state.get(&ws_id),
        ),
        (
            DispatchSlotKind::Triage,
            app.board_bug_triage_dispatch.get(&ws_id),
        ),
    ];
    let mut candidates: Vec<(DispatchSlotKind, &str, &OpenSpecDispatchState)> = Vec::new();
    for (kind, ds_opt) in ordered {
        if let Some(ds) = ds_opt {
            if let Some(phase) = ds.active_phase.as_deref() {
                if phase_allowed(phase) {
                    candidates.push((kind, phase, ds));
                }
            }
        }
    }
    let (slot_kind, phase, ds) = candidates
        .into_iter()
        .max_by_key(|(_, _, ds)| (ds.dispatched_at, ds.dispatch_seq))?;

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let in_cooldown =
        !ds.seen_busy && now.saturating_sub(ds.dispatched_at) < DISPATCH_IDLE_COOLDOWN_SECS;

    let target_agent = ds
        .target_agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let matched_term = target_agent
        .as_deref()
        .and_then(|ag| terminals.iter().find(|t| t.agent_name == ag));
    let online_agent = matched_term
        .filter(|t| t.is_alive())
        .map(|t| t.agent_name.clone());

    let status_lbl = match matched_term {
        Some(t) if !t.is_alive() => "已退出",
        // 审批弹窗（含尾屏可见信任/权限提示）与首次就绪前 Busy 都需在看板明确透出
        Some(t) if t.has_approval_visible_or_waiting() => "等待审批",
        Some(t) if t.is_awaiting_initial_ready() => "启动中",
        Some(t) => match t.agent_state() {
            AgentState::Busy => "运行中",
            AgentState::WaitingApproval => "等待审批",
            AgentState::Starting => "启动中",
            AgentState::Idle => {
                if in_cooldown {
                    "启动中"
                } else {
                    "空闲"
                }
            }
            AgentState::Exited => "已退出",
        },
        None => "已离线",
    };

    let phase_lbl = dispatch_phase_short_label(phase);
    let label_text = match target_agent.as_deref() {
        Some(ag) => format!("{phase_lbl} · @{ag}（{status_lbl}）"),
        None => format!("{phase_lbl}（{status_lbl}）"),
    };

    let tokens = UiTokens::from_theme(theme);
    let (tone, icon) = match slot_kind {
        DispatchSlotKind::Apply => (&tokens.purple, LucideIcon::Zap),
        DispatchSlotKind::Req
        | DispatchSlotKind::Finalize
        | DispatchSlotKind::Plan
        | DispatchSlotKind::Triage => (&tokens.info, LucideIcon::Sparkles),
    };
    let hover_bg = tone.border.opacity(0.22);
    let clear_hover_bg = tone.border.opacity(0.45);
    let clear_fg = tone.fg;

    let mut bar = h_flex()
        .id(match slot_kind {
            DispatchSlotKind::Apply => "board-active-dispatch-bar-apply",
            DispatchSlotKind::Req => "board-active-dispatch-bar-req",
            DispatchSlotKind::Finalize => "board-active-dispatch-bar-finalize",
            DispatchSlotKind::Plan => "board-active-dispatch-bar",
            DispatchSlotKind::Triage => "board-active-dispatch-bar-triage",
        })
        .w_full()
        .h(px(DRIFT_BANNER_H))
        .flex_shrink_0()
        .px(px(16.0))
        .gap_2()
        .items_center()
        .justify_between()
        .bg(tone.bg)
        .border_b_1()
        .border_color(tone.border);

    if let Some(ag_jump) = online_agent {
        let tip = format!("点击聚焦终端 @{ag_jump}");
        bar = bar
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.active_tab = MainTab::Swarm;
                this.activate_workspace_terminal(ws_id, Some(ag_jump.clone()));
                let fh = this.ensure_terminal_focus_handle(ws_id, &ag_jump, cx);
                fh.focus(window, cx);
                cx.notify();
            }));
    }

    bar = bar
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .gap(px(8.0))
                .items_center()
                .child(Icon::new(icon).size(px(13.0)).text_color(tone.fg))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tone.fg)
                        .child(label_text),
                ),
        )
        .child(
            div()
                .id(match slot_kind {
                    DispatchSlotKind::Apply => "board-active-dispatch-clear-apply",
                    DispatchSlotKind::Req => "board-active-dispatch-clear-req",
                    DispatchSlotKind::Finalize => "board-active-dispatch-clear-finalize",
                    DispatchSlotKind::Plan => "board-active-dispatch-clear",
                    DispatchSlotKind::Triage => "board-active-dispatch-clear-triage",
                })
                .flex_shrink_0()
                .cursor_pointer()
                .p(px(2.0))
                .rounded(px(ui_tokens::RADIUS_SM))
                .text_color(clear_fg.opacity(0.8))
                .hover(move |s| s.bg(clear_hover_bg).text_color(clear_fg))
                .tooltip(|window, cx| Tooltip::new("手动结束当前派发态").build(window, cx))
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    match slot_kind {
                        DispatchSlotKind::Apply => this.clear_board_apply_dispatch_state(cx),
                        DispatchSlotKind::Req => {
                            // 仅清除所显示的需求侧派发态，保留并存的独立定稿派发态
                            if let Some(prev) = this.board_req_dispatch_state.remove(&ws_id) {
                                if prev.active_phase.as_deref() == Some("amend_explore") {
                                    this.amend_explore_session_choices.remove(&ws_id);
                                }
                                cx.notify();
                            }
                        }
                        DispatchSlotKind::Finalize => {
                            // 仅清除独立定稿派发态，保留并存的 amend_explore 探索派发
                            let removed = this.amend_finalize_dispatch_state.remove(&ws_id);
                            this.amend_finalize_preparing.remove(&ws_id);
                            if removed.is_some() {
                                cx.notify();
                            }
                        }
                        DispatchSlotKind::Plan => this.clear_board_dispatch_state(cx),
                        DispatchSlotKind::Triage => this.clear_board_bug_triage_dispatch(cx),
                    }
                }))
                .child(Icon::new(LucideIcon::X).size(px(12.0))),
        );

    Some(bar.into_any_element())
}

// ---------------------------------------------------------------------------
// 看板 AI 派发目标会话选择器（从 board_view.rs 完整迁移）
// ---------------------------------------------------------------------------

#[allow(dead_code)]
fn format_session_button_title(agent_name: &str, display_title: &str) -> String {
    let trimmed = display_title.trim();
    if !trimmed.is_empty() && trimmed != agent_name && trimmed != format!("@{agent_name}") {
        let short: String = trimmed.chars().take(20).collect();
        let ellipsis = if trimmed.chars().count() > 20 {
            "..."
        } else {
            ""
        };
        format!("{short}{ellipsis} ▾")
    } else {
        format!("@{agent_name} ▾")
    }
}

#[allow(dead_code)]
fn format_session_menu_label(agent_name: &str, pid: &str, display_title: &str) -> String {
    let trimmed = display_title.trim();
    if !trimmed.is_empty() && trimmed != agent_name && trimmed != format!("@{agent_name}") {
        let short: String = trimmed.chars().take(24).collect();
        let ellipsis = if trimmed.chars().count() > 24 {
            "..."
        } else {
            ""
        };
        format!("{short}{ellipsis} (@{agent_name})")
    } else {
        format!("@{agent_name} ({pid})")
    }
}

fn truncate_model_summary(model: &str, max_chars: usize) -> String {
    let trimmed = model.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let prefix: String = trimmed.chars().take(max_chars).collect();
        format!("{prefix}...")
    }
}

fn resolve_model_paseo_meta(
    models: &[DiscoveredModel],
    model_id: Option<&str>,
) -> (Option<String>, Vec<String>, Option<String>) {
    let Some(mid) = model_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return (None, Vec::new(), None);
    };
    if let Some(found) = models.iter().find(|m| m.id == mid) {
        let display_name = found
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != found.id.as_str())
            .map(str::to_string);
        return (
            display_name,
            found.efforts.clone(),
            found.default_effort.clone(),
        );
    }
    (None, Vec::new(), None)
}

fn next_effort_after_model_change(
    supports_effort: bool,
    models: &[DiscoveredModel],
    next_model: Option<&str>,
    current_effort: Option<&str>,
) -> Option<String> {
    if !supports_effort {
        return None;
    }
    let clean_effort = current_effort
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let Some(eff) = clean_effort else {
        return None;
    };
    let (_, efforts, _) = resolve_model_paseo_meta(models, next_model);
    if !efforts.is_empty() && !efforts.iter().any(|e| e == &eff) {
        None
    } else {
        Some(eff)
    }
}

/// 看板 AI 派发目标会话选择器（支持复用兼容阶段已有在线会话或新建指定 CLI + 模型 + 推理强度会话）
#[allow(dead_code)]
pub(crate) fn render_board_session_selector(
    id: &'static str,
    size: Size,
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    target_slot: StageSlot,
    target_phase_tag: Option<&str>,
    choice: &Result<BoardSessionChoice, String>,
    on_select: impl Fn(&mut ArbiterApp, BoardSessionChoice, &mut Context<ArbiterApp>) + Clone + 'static,
    cx: &mut Context<ArbiterApp>,
) -> impl IntoElement {
    render_board_session_selector_weak(
        id,
        size,
        app,
        ws_id,
        target_slot,
        target_phase_tag,
        choice,
        on_select,
        cx.weak_entity(),
    )
}

pub(crate) fn render_board_session_selector_weak(
    id: &'static str,
    size: Size,
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    target_slot: StageSlot,
    target_phase_tag: Option<&str>,
    choice: &Result<BoardSessionChoice, String>,
    on_select: impl Fn(&mut ArbiterApp, BoardSessionChoice, &mut Context<ArbiterApp>) + Clone + 'static,
    app_weak: WeakEntity<ArbiterApp>,
) -> AnyElement {
    let ai_providers: Vec<(String, String, bool, bool)> = app
        .plugin_host
        .available_providers()
        .into_iter()
        .filter(|p| p.id != "shell")
        .map(|p| {
            let supports_model = crate::state::provider_supports_model_flag(&p);
            let supports_effort = crate::state::provider_supports_effort_flag(&p);
            (p.id, p.name, supports_model, supports_effort)
        })
        .collect();
    let live_ai_terms: Vec<(String, String, String)> = app
        .collect_compatible_live_stage_snapshots(ws_id, target_slot, target_phase_tag)
        .into_iter()
        .map(|t| (t.agent_name, t.provider_id, t.display_title))
        .collect();
    let review_guard =
        app.review_author_guard_for_dispatch(ws_id, Some(target_slot), target_phase_tag);
    let review_authors: std::collections::HashSet<String> = review_guard.authors;
    let missing_review_authors = review_guard.missing_authors;

    let default_pid = ai_providers
        .iter()
        .find(|(pid, _, _, _)| *pid == app.selected_provider_id)
        .or_else(|| ai_providers.first())
        .map(|(pid, _, _, _)| pid.clone());

    let is_new_session = matches!(choice, Ok(BoardSessionChoice::NewSession { .. }));

    let (
        btn_icon,
        btn_label,
        btn_tip,
        active_new_pid,
        active_new_model,
        active_new_effort,
        active_new_supports_model,
        active_new_supports_effort,
        active_existing,
    ) = match choice {
        Ok(BoardSessionChoice::Existing(name)) => {
            let default_entry = default_pid
                .as_deref()
                .and_then(|pid| ai_providers.iter().find(|(p, _, _, _)| p == pid));
            let default_supports_model = default_entry.is_some_and(|(_, _, s, _)| *s);
            let default_supports_effort = default_entry.is_some_and(|(_, _, _, e)| *e);
            if let Some((agent_name, _, display_title)) = live_ai_terms.iter().find(|(n, _, _)| n == name) {
                let is_author = review_authors.contains(agent_name.as_str());
                let (lbl, tip) = if missing_review_authors {
                    (
                        format!("{label}（缺少作者记录 · 禁止派发）", label = format_session_button_title(agent_name, display_title)),
                        "严格互审已开启但待审任务缺少持久化作者记录（assignee/review_submitter），无法校验防自审，已拒绝自动与显式派发；请先补齐任务执行作者记录".to_string(),
                    )
                } else if is_author {
                    (
                        format!("{label}（任务作者 · 禁止自审）", label = format_session_button_title(agent_name, display_title)),
                        format!(
                            "会话标题：{display_title} (@{agent_name}) · 严格互审开启时任务作者（assignee/review_submitter）禁止担任审查人，请改选其他在线 AI 终端"
                        ),
                    )
                } else {
                    (
                        format_session_button_title(agent_name, display_title),
                        format!("发往已有会话：{display_title} (@{agent_name})"),
                    )
                };
                (
                    LucideIcon::Terminal,
                    lbl,
                    tip,
                    default_pid.clone(),
                    None,
                    None,
                    default_supports_model,
                    default_supports_effort,
                    (!is_author && !missing_review_authors).then(|| agent_name.clone()),
                )
            } else {
                (
                    LucideIcon::Terminal,
                    format!("@{name} (离线) ▾"),
                    "指定会话已退出或不在线，请改选已有在线会话或新建会话".to_string(),
                    default_pid.clone(),
                    None,
                    None,
                    default_supports_model,
                    default_supports_effort,
                    None,
                )
            }
        }
        Ok(BoardSessionChoice::NewSession { provider_id, model, effort }) => {
            let resolved_pid = provider_id.as_ref()
                .filter(|pid| ai_providers.iter().any(|(id, _, _, _)| id == *pid))
                .cloned()
                .or_else(|| default_pid.clone());
            let resolved_entry = resolved_pid
                .as_deref()
                .and_then(|pid| ai_providers.iter().find(|(id, _, _, _)| id == pid));
            let pname = resolved_entry.map(|(_, name, _, _)| name.as_str());
            let supports_model = resolved_entry.is_some_and(|(_, _, s, _)| *s);
            let supports_effort = resolved_entry.is_some_and(|(_, _, _, e)| *e);
            let resolved_model = if supports_model {
                model.as_deref()
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
                    .map(str::to_string)
            } else {
                None
            };
            let resolved_effort = if supports_effort {
                effort.as_deref()
                    .map(str::trim)
                    .filter(|e| !e.is_empty())
                    .map(str::to_string)
            } else {
                None
            };
            let model_display_name = resolved_pid
                .as_deref()
                .zip(resolved_model.as_deref())
                .and_then(|(pid, mid)| {
                    let cached = app.cached_models_for_provider(pid);
                    resolve_model_paseo_meta(&cached, Some(mid)).0
                });
            let model_badge = model_display_name.as_deref().or(resolved_model.as_deref());
            let label = match (pname, model_badge, resolved_effort.as_deref()) {
                (Some(n), Some(m), Some(eff)) => {
                    format!(
                        "新建会话 ({n} · {} · {eff}) ▾",
                        truncate_model_summary(m, 14)
                    )
                }
                (Some(n), Some(m), None) => {
                    format!("新建会话 ({n} · {}) ▾", truncate_model_summary(m, 16))
                }
                (Some(n), None, Some(eff)) => format!("新建会话 ({n} · {eff}) ▾"),
                (Some(n), None, None) => format!("新建会话 ({n}) ▾"),
                (None, _, _) => "新建会话 ▾".to_string(),
            };
            let tip = match (
                pname,
                model_display_name.as_deref(),
                resolved_model.as_deref(),
                resolved_effort.as_deref(),
            ) {
                (Some(n), Some(dname), Some(mid), Some(eff)) => {
                    format!(
                        "新建 {n} 会话（模型: {dname} [{mid}] · 推理强度: {eff}），不复用已有终端"
                    )
                }
                (Some(n), Some(dname), Some(mid), None) => {
                    format!("新建 {n} 会话（模型: {dname} [{mid}]），不复用已有终端")
                }
                (Some(n), None, Some(mid), Some(eff)) => {
                    format!("新建 {n} 会话（模型: {mid} · 推理强度: {eff}），不复用已有终端")
                }
                (Some(n), None, Some(mid), None) => {
                    format!("新建 {n} 会话（模型: {mid}），不复用已有终端")
                }
                (Some(n), _, None, Some(eff)) => {
                    format!("新建 {n} 会话（推理强度: {eff}），不复用已有终端")
                }
                _ => "新建会话接收本次指令，不复用已有终端".to_string(),
            };
            (
                LucideIcon::Plus,
                label,
                tip,
                resolved_pid,
                resolved_model,
                resolved_effort,
                supports_model,
                supports_effort,
                None,
            )
        }
        _ => (
            LucideIcon::TriangleAlert,
            "请选择派发目标 ▾".to_string(),
            choice.as_ref().err().map_or_else(
                || "当前还没有可用的派发目标".to_string(),
                |message| message.clone(),
            ),
            default_pid.clone(),
            None,
            None,
            false,
            false,
            None,
        ),
    };

    let trigger_btn = Button::new(id)
        .secondary()
        .with_size(size)
        .icon(btn_icon)
        .label(btn_label)
        .tooltip(btn_tip);

    div()
        .id(SharedString::from(format!("{id}-wrap")))
        .flex_shrink_0()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            Popover::new(SharedString::from(format!("{id}-popover")))
                .anchor(Anchor::TopLeft)
                .p_2()
                .w(px(340.))
                .trigger(trigger_btn)
                .content(move |_, window, cx| {
                    let theme = cx.theme().clone();
                    let tokens = UiTokens::from_theme(&theme);
                    let mut col = v_flex().w_full().gap_1p5();

                    if !live_ai_terms.is_empty() {
                        col = col.child(
                            div()
                                .px_1()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.muted_foreground)
                                .child("已有在线会话"),
                        );
                        let mut live_list = v_flex().w_full().gap(px(2.));
                        for (idx, (agent_name, pid, display_title)) in
                            live_ai_terms.iter().enumerate()
                        {
                            let checked = active_existing.as_deref() == Some(agent_name.as_str());
                            let is_review_author = review_authors.contains(agent_name.as_str());
                            let label = if missing_review_authors {
                                format!(
                                    "{}（缺少作者记录 · 禁止派发）",
                                    format_session_menu_label(agent_name, pid, display_title)
                                )
                            } else if is_review_author {
                                format!(
                                    "{}（任务作者 · 禁止自审）",
                                    format_session_menu_label(agent_name, pid, display_title)
                                )
                            } else {
                                format_session_menu_label(agent_name, pid, display_title)
                            };
                            let ag_c = agent_name.clone();
                            let ag_notice = agent_name.clone();
                            let w = app_weak.clone();
                            let cb = on_select.clone();
                            live_list = live_list.child(
                                h_flex()
                                    .id(SharedString::from(format!("{id}-existing-{idx}")))
                                    .w_full()
                                    .h(px(26.))
                                    .px_2()
                                    .gap_1p5()
                                    .items_center()
                                    .rounded(px(ui_tokens::RADIUS_SM))
                                    .cursor_pointer()
                                    .bg(if checked {
                                        tokens.row_active
                                    } else {
                                        theme.transparent
                                    })
                                    .hover(|s| {
                                        if checked {
                                            s.bg(tokens.row_active)
                                        } else {
                                            s.bg(tokens.row_hover)
                                        }
                                    })
                                    .on_click(cx.listener(
                                        move |state: &mut PopoverState, _, window, cx| {
                                            state.dismiss(window, cx);
                                            if let Some(ent) = w.upgrade() {
                                                ent.update(cx, |this, app_cx| {
                                                    if missing_review_authors {
                                                        this.set_notice(
                                                            true,
                                                            "严格互审已开启但待审任务缺少持久化作者记录（assignee/review_submitter），无法校验防自审，已拒绝自动与显式派发；请先补齐任务执行作者记录"
                                                                .to_string(),
                                                            app_cx,
                                                        );
                                                        return;
                                                    }
                                                    if is_review_author {
                                                        this.set_notice(
                                                            true,
                                                            format!(
                                                                "严格互审禁止作者自审：@{ag_notice} 属于待审任务作者集合（assignee/review_submitter），请改选其他在线 AI 终端"
                                                            ),
                                                            app_cx,
                                                        );
                                                        return;
                                                    }
                                                    cb(
                                                        this,
                                                        BoardSessionChoice::Existing(ag_c.clone()),
                                                        app_cx,
                                                    );
                                                });
                                            }
                                        },
                                    ))
                                    .child(
                                        div()
                                            .w(px(12.))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .when(checked, |el| {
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
                                            .text_xs()
                                            .text_color(if is_review_author || missing_review_authors {
                                                tokens.danger.fg
                                            } else {
                                                theme.foreground
                                            })
                                            .child(label),
                                    ),
                            );
                        }
                        col = col.child(live_list);
                    }

                    if !live_ai_terms.is_empty() && !ai_providers.is_empty() {
                        col = col.child(div().h(px(1.)).bg(theme.border.opacity(0.6)));
                    }

                    if !ai_providers.is_empty() {
                        col = col.child(
                            div()
                                .px_1()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.muted_foreground)
                                .child("新建会话"),
                        );
                        let mut cli_list = v_flex().w_full().gap(px(2.));
                        for (idx, (pid, pname, _, supports_effort)) in
                            ai_providers.iter().enumerate()
                        {
                            let same_pid = active_new_pid.as_deref() == Some(pid.as_str());
                            let checked = is_new_session && same_pid;
                            let pid_c = pid.clone();
                            let next_model = if same_pid {
                                active_new_model.clone()
                            } else {
                                None
                            };
                            let next_effort = if same_pid && *supports_effort {
                                active_new_effort.clone()
                            } else {
                                None
                            };
                            let w = app_weak.clone();
                            let cb = on_select.clone();
                            cli_list = cli_list.child(
                                h_flex()
                                    .id(SharedString::from(format!("{id}-new-cli-{idx}")))
                                    .w_full()
                                    .h(px(26.))
                                    .px_2()
                                    .gap_1p5()
                                    .items_center()
                                    .rounded(px(ui_tokens::RADIUS_SM))
                                    .cursor_pointer()
                                    .bg(if checked {
                                        tokens.row_active
                                    } else {
                                        theme.transparent
                                    })
                                    .hover(|s| {
                                        if checked {
                                            s.bg(tokens.row_active)
                                        } else {
                                            s.bg(tokens.row_hover)
                                        }
                                    })
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = w.upgrade() {
                                            ent.update(cx, |this, app_cx| {
                                                if missing_review_authors {
                                                    this.set_notice(
                                                        true,
                                                        "严格互审已开启但待审任务缺少持久化作者记录（assignee/review_submitter），无法校验防自审，已拒绝自动与显式派发；请先补齐任务执行作者记录"
                                                            .to_string(),
                                                        app_cx,
                                                    );
                                                    return;
                                                }
                                                cb(
                                                    this,
                                                    BoardSessionChoice::NewSession {
                                                        provider_id: Some(pid_c.clone()),
                                                        model: next_model.clone(),
                                                        effort: next_effort.clone(),
                                                    },
                                                    app_cx,
                                                );
                                            });
                                        }
                                    })
                                    .child(
                                        div()
                                            .w(px(12.))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .when(checked, |el| {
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
                                            .text_xs()
                                            .text_color(theme.foreground)
                                            .child(format!("新建 {pname} 会话")),
                                    ),
                            );
                        }
                        col = col.child(cli_list);

                        if let Some(pid_sel) = active_new_pid.clone() {
                            let pid_for_model = pid_sel.clone();
                            let cur_model = active_new_model.clone();
                            let cur_effort = active_new_effort.clone();
                            let cb_model = on_select.clone();
                            let picker_bundle = app_weak.upgrade().map(|ent| {
                                ent.update(cx, |this, app_cx| {
                                    let cached_models = this.cached_models_for_provider(&pid_sel);
                                    let cached_for_cb = cached_models.clone();
                                    let cur_effort_for_cb = cur_effort.clone();
                                    let picker_el = crate::modals::render_searchable_model_picker(
                                        format!("{id}-model"),
                                        &pid_sel,
                                        cur_model.as_deref(),
                                        active_new_supports_model,
                                        this,
                                        window,
                                        app_cx,
                                        move |app_mut, picked_model, cb_cx| {
                                            if missing_review_authors {
                                                app_mut.set_notice(
                                                    true,
                                                    "严格互审已开启但待审任务缺少持久化作者记录（assignee/review_submitter），无法校验防自审，已拒绝自动与显式派发；请先补齐任务执行作者记录"
                                                        .to_string(),
                                                    cb_cx,
                                                );
                                                return;
                                            }
                                            let next_effort = next_effort_after_model_change(
                                                active_new_supports_effort,
                                                &cached_for_cb,
                                                picked_model.as_deref(),
                                                cur_effort_for_cb.as_deref(),
                                            );
                                            cb_model(
                                                app_mut,
                                                BoardSessionChoice::NewSession {
                                                    provider_id: Some(pid_for_model.clone()),
                                                    model: picked_model,
                                                    effort: next_effort,
                                                },
                                                cb_cx,
                                            );
                                        },
                                    );
                                    (cached_models, picker_el)
                                })
                            });
                            if let Some((cached_models, picker_el)) = picker_bundle {
                                let lookup_id = cur_model
                                    .clone()
                                    .or_else(|| detect_native_default_model(&pid_sel));
                                let (model_display_name, _, _) =
                                    resolve_model_paseo_meta(&cached_models, lookup_id.as_deref());

                                let mut model_section = v_flex()
                                    .w_full()
                                    .gap_1()
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_xs()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme.muted_foreground)
                                                    .child("模型"),
                                            ),
                                    )
                                    .child(div().w_full().min_w(px(0.)).child(picker_el));

                                if let Some(mid) = cur_model.as_deref()
                                    && let Some(dname) = model_display_name
                                {
                                    model_section = model_section.child(
                                        h_flex()
                                            .w_full()
                                            .px_2()
                                            .py_1()
                                            .gap_2()
                                            .items_center()
                                            .justify_between()
                                            .rounded(px(ui_tokens::RADIUS_SM))
                                            .bg(tokens.row_active)
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w(px(0.))
                                                    .truncate()
                                                    .text_xs()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme.foreground)
                                                    .child(dname),
                                            )
                                            .child(
                                                div()
                                                    .max_w(px(150.))
                                                    .truncate()
                                                    .font_family("Menlo")
                                                    .text_size(px(11.))
                                                    .text_color(theme.muted_foreground)
                                                    .child(mid.to_string()),
                                            ),
                                    );
                                }

                                col = col
                                    .child(div().h(px(1.)).bg(theme.border.opacity(0.6)))
                                    .child(model_section);
                            }
                        }
                    }

                    col.into_any_element()
                }),
        )
        .into_any_element()
}
