use std::time::{SystemTime, UNIX_EPOCH};

use arbiter_plugin::{DiscoveredModel, detect_native_default_model};
use arbiter_swarm::{AgentState, REQUIREMENT_PHASE_TAG, StageSlot, phase_tag_display_label};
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
                .child(item.label),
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
        _ => "AI 处理中",
    }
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
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum DispatchSlotKind {
        Apply,
        Req,
        Plan,
    }

    let terminals = app.hub.workspace_terminals(ws_id);

    let sync_seen_busy = |ds: &mut OpenSpecDispatchState| {
        if ds.active_phase.is_some()
            && !ds.seen_busy
            && ds.target_agent.as_deref().is_some_and(|name| {
                terminals.iter().any(|t| {
                    t.agent_name == name
                        && matches!(
                            t.agent_state(),
                            AgentState::Busy | AgentState::WaitingApproval
                        )
                })
            })
        {
            ds.seen_busy = true;
        }
    };
    if let Some(ds) = app.board_dispatch_state.get_mut(&ws_id) {
        sync_seen_busy(ds);
    }
    if let Some(ds) = app.board_req_dispatch_state.get_mut(&ws_id) {
        sync_seen_busy(ds);
    }
    if let Some(ds) = app.board_apply_dispatch_state.get_mut(&ws_id) {
        sync_seen_busy(ds);
    }

    let (slot_kind, phase, ds) = app
        .board_apply_dispatch_state
        .get(&ws_id)
        .and_then(|ds| {
            let phase = ds.active_phase.as_deref()?;
            target_phases
                .contains(&phase)
                .then_some((DispatchSlotKind::Apply, phase, ds))
        })
        .or_else(|| {
            app.board_req_dispatch_state.get(&ws_id).and_then(|ds| {
                let phase = ds.active_phase.as_deref()?;
                target_phases
                    .contains(&phase)
                    .then_some((DispatchSlotKind::Req, phase, ds))
            })
        })
        .or_else(|| {
            app.board_dispatch_state.get(&ws_id).and_then(|ds| {
                let phase = ds.active_phase.as_deref()?;
                target_phases
                    .contains(&phase)
                    .then_some((DispatchSlotKind::Plan, phase, ds))
            })
        })?;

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

    let status_lbl = match matched_term.map(|t| t.agent_state()) {
        Some(AgentState::Busy) => "运行中",
        Some(AgentState::WaitingApproval) => "等待审批",
        Some(AgentState::Starting) => "启动中",
        Some(AgentState::Idle) => {
            if in_cooldown {
                "启动中"
            } else {
                "空闲"
            }
        }
        Some(AgentState::Exited) => "已退出",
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
        DispatchSlotKind::Req | DispatchSlotKind::Plan => (&tokens.info, LucideIcon::Sparkles),
    };
    let hover_bg = tone.border.opacity(0.22);
    let clear_hover_bg = tone.border.opacity(0.45);
    let clear_fg = tone.fg;

    let mut bar = h_flex()
        .id(match slot_kind {
            DispatchSlotKind::Apply => "board-active-dispatch-bar-apply",
            DispatchSlotKind::Req => "board-active-dispatch-bar-req",
            DispatchSlotKind::Plan => "board-active-dispatch-bar",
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
                    DispatchSlotKind::Plan => "board-active-dispatch-clear",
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
                        DispatchSlotKind::Req => this.clear_board_req_dispatch_state(cx),
                        DispatchSlotKind::Plan => this.clear_board_dispatch_state(cx),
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
    choice: &BoardSessionChoice,
    on_select: impl Fn(&mut ArbiterApp, BoardSessionChoice, &mut Context<ArbiterApp>) + Clone + 'static,
    cx: &mut Context<ArbiterApp>,
) -> impl IntoElement {
    render_board_session_selector_weak(id, size, app, ws_id, choice, on_select, cx.weak_entity())
}

pub(crate) fn render_board_session_selector_weak(
    id: &'static str,
    size: Size,
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    choice: &BoardSessionChoice,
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
        .collect_compatible_live_stage_snapshots(
            ws_id,
            StageSlot::Planning,
            Some(REQUIREMENT_PHASE_TAG),
        )
        .into_iter()
        .map(|t| (t.agent_name, t.provider_id, t.display_title))
        .collect();

    let default_pid = ai_providers
        .iter()
        .find(|(pid, _, _, _)| *pid == app.selected_provider_id)
        .or_else(|| ai_providers.first())
        .map(|(pid, _, _, _)| pid.clone());

    let effective_choice = match choice {
        BoardSessionChoice::FollowRole => BoardSessionChoice::NewSession {
            provider_id: None,
            model: None,
            effort: None,
        },
        other => other.clone(),
    };
    let is_new_session = matches!(effective_choice, BoardSessionChoice::NewSession { .. });
    let matched_existing = match &effective_choice {
        BoardSessionChoice::Existing(name) => live_ai_terms.iter().find(|(n, _, _)| n == name),
        BoardSessionChoice::FollowRole | BoardSessionChoice::NewSession { .. } => None,
    };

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
    ) = match &effective_choice {
        BoardSessionChoice::Existing(name) => {
            let default_entry = default_pid
                .as_deref()
                .and_then(|pid| ai_providers.iter().find(|(p, _, _, _)| p == pid));
            let default_supports_model = default_entry.is_some_and(|(_, _, s, _)| *s);
            let default_supports_effort = default_entry.is_some_and(|(_, _, _, e)| *e);
            if let Some((agent_name, _, display_title)) = matched_existing {
                (
                    LucideIcon::Terminal,
                    format_session_button_title(agent_name, display_title),
                    format!("发往已有会话：{display_title} (@{agent_name})"),
                    default_pid.clone(),
                    None,
                    None,
                    default_supports_model,
                    default_supports_effort,
                    Some(agent_name.clone()),
                )
            } else {
                let incompatible_phase = app
                    .collect_live_stage_snapshots(ws_id)
                    .into_iter()
                    .find(|t| t.agent_name == *name)
                    .and_then(|t| phase_tag_display_label(t.phase_tag.as_deref()));
                let (lbl, tip) = match incompatible_phase {
                    Some(phase_lbl) => (
                        format!("@{name} ({phase_lbl}) ▾"),
                        format!(
                            "会话 @{name} 当前属于「{phase_lbl}」阶段，与需求阶段不兼容，请改选已有兼容会话或新建会话"
                        ),
                    ),
                    None => (
                        format!("@{name} (离线) ▾"),
                        "指定会话已退出，请改选已有在线会话或新建会话".to_string(),
                    ),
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
                    None,
                )
            }
        }
        BoardSessionChoice::NewSession { .. } | BoardSessionChoice::FollowRole => {
            let (pid_opt, model_opt, effort_opt) = match &effective_choice {
                BoardSessionChoice::NewSession {
                    provider_id,
                    model,
                    effort,
                } => (provider_id.as_ref(), model.as_deref(), effort.as_deref()),
                _ => (None, None, None),
            };
            let resolved_pid = pid_opt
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
                model_opt
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
                    .map(str::to_string)
            } else {
                None
            };
            let resolved_effort = if supports_effort {
                effort_opt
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
                            let label = format_session_menu_label(agent_name, pid, display_title);
                            let ag_c = agent_name.clone();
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
                                            .text_color(theme.foreground)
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
                            let pid_for_edit = pid_sel.clone();
                            let cur_model = active_new_model.clone();
                            let cur_effort = active_new_effort.clone();
                            let cb_model = on_select.clone();
                            let w_edit = app_weak.clone();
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
                                let (model_display_name, mut efforts, default_effort) =
                                    resolve_model_paseo_meta(&cached_models, lookup_id.as_deref());
                                if let Some(ref ce) = cur_effort
                                    && !efforts.is_empty()
                                    && !efforts.iter().any(|e| e == ce)
                                {
                                    efforts.push(ce.clone());
                                }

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
                                            )
                                            .child(
                                                Button::new(SharedString::from(format!(
                                                    "{id}-edit-models"
                                                )))
                                                .ghost()
                                                .with_size(Size::XSmall)
                                                .label("✎ 编辑模型")
                                                .tooltip(
                                                    "编辑当前 CLI 的模型清单与推理强度",
                                                )
                                                .on_click(cx.listener(
                                                    move |pop_state: &mut PopoverState,
                                                          _,
                                                          window,
                                                          cx| {
                                                        pop_state.dismiss(window, cx);
                                                        if let Some(ent) = w_edit.upgrade() {
                                                            ent.update(cx, |this, app_cx| {
                                                                this.open_provider_models_editor(
                                                                    pid_for_edit.clone(),
                                                                    window,
                                                                    app_cx,
                                                                );
                                                            });
                                                        }
                                                    },
                                                )),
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

                                if active_new_supports_effort
                                    && (!efforts.is_empty() || cur_effort.is_some())
                                {
                                    let mut chips = h_flex().w_full().flex_wrap().gap_1();
                                    let is_default_eff = cur_effort.is_none();
                                    let w_eff_def = app_weak.clone();
                                    let cb_eff_def = on_select.clone();
                                    let pid_eff_def = pid_sel.clone();
                                    let model_eff_def = cur_model.clone();
                                    chips =
                                        chips.child(
                                            Button::new(SharedString::from(format!(
                                                "{id}-effort-default"
                                            )))
                                            .with_size(Size::XSmall)
                                            .when(is_default_eff, |b| b.primary())
                                            .when(!is_default_eff, |b| b.secondary())
                                            .label("跟随 CLI")
                                            .on_click(move |_, _, cx| {
                                                if let Some(ent) = w_eff_def.upgrade() {
                                                    ent.update(cx, |this, app_cx| {
                                                        cb_eff_def(
                                                            this,
                                                            BoardSessionChoice::NewSession {
                                                                provider_id: Some(
                                                                    pid_eff_def.clone(),
                                                                ),
                                                                model: model_eff_def.clone(),
                                                                effort: None,
                                                            },
                                                            app_cx,
                                                        );
                                                    });
                                                }
                                            }),
                                        );

                                    for (eff_idx, eff_val) in efforts.iter().enumerate() {
                                        let is_eff_cur =
                                            cur_effort.as_deref() == Some(eff_val.as_str());
                                        let eff_for_cb = eff_val.clone();
                                        let pid_eff = pid_sel.clone();
                                        let model_eff = cur_model.clone();
                                        let w_eff = app_weak.clone();
                                        let cb_eff = on_select.clone();
                                        chips = chips.child(
                                            Button::new(SharedString::from(format!(
                                                "{id}-effort-{eff_idx}"
                                            )))
                                            .with_size(Size::XSmall)
                                            .when(is_eff_cur, |b| b.primary())
                                            .when(!is_eff_cur, |b| b.secondary())
                                            .label(eff_val.clone())
                                            .on_click(move |_, _, cx| {
                                                if let Some(ent) = w_eff.upgrade() {
                                                    ent.update(cx, |this, app_cx| {
                                                        cb_eff(
                                                            this,
                                                            BoardSessionChoice::NewSession {
                                                                provider_id: Some(pid_eff.clone()),
                                                                model: model_eff.clone(),
                                                                effort: Some(eff_for_cb.clone()),
                                                            },
                                                            app_cx,
                                                        );
                                                    });
                                                }
                                            }),
                                        );
                                    }

                                    let effort_header = h_flex()
                                        .w_full()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.muted_foreground)
                                                .child("推理强度"),
                                        )
                                        .when_some(default_effort, |el, def_eff| {
                                            el.child(
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(theme.muted_foreground)
                                                    .child(format!("默认: {def_eff}")),
                                            )
                                        });

                                    model_section = model_section.child(effort_header).child(chips);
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
