use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};

use arbiter_plugin::detect_native_default_model;
use arbiter_swarm::{AgentState, ManagedTerminal};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::state::{
    ArbiterApp, MainTab, RenameTarget, TerminalLayout, is_valid_cli_model_id_input,
    provider_supports_effort_flag, provider_supports_model_flag,
};
use crate::ui_tokens;

const SWARM_LAUNCH_ROLE_OPTIONS: [(&str, &str); 4] = [
    ("worker", "协作"),
    ("coder", "编码"),
    ("reviewer", "审查"),
    ("lead", "主控"),
];

type ModelEffortCallback =
    Rc<dyn Fn(&mut ArbiterApp, Option<String>, Option<String>, &mut Context<ArbiterApp>)>;

struct SwarmModelPickerEntry {
    search_input: Entity<InputState>,
    on_select: Rc<RefCell<Option<ModelEffortCallback>>>,
    active_popover: Rc<RefCell<Option<WeakEntity<PopoverState>>>>,
    selected_effort: Rc<RefCell<Option<String>>>,
    supports_effort: Rc<RefCell<bool>>,
    provider_id: Rc<RefCell<String>>,
}

thread_local! {
    static SWARM_MODEL_PICKERS: RefCell<HashMap<(WindowId, String), SwarmModelPickerEntry>> =
        RefCell::new(HashMap::new());
}

static SWARM_LAUNCH_MODELS: OnceLock<
    Mutex<HashMap<(uuid::Uuid, String), (Option<String>, Option<String>)>>,
> = OnceLock::new();

static SWARM_LAUNCH_ROLES: OnceLock<Mutex<HashMap<uuid::Uuid, String>>> = OnceLock::new();

fn normalize_opt_str(val: Option<String>) -> Option<String> {
    val.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn get_swarm_launch_model_effort(
    ws_id: uuid::Uuid,
    provider_id: &str,
) -> (Option<String>, Option<String>) {
    SWARM_LAUNCH_MODELS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .ok()
        .and_then(|m| m.get(&(ws_id, provider_id.to_string())).cloned())
        .unwrap_or((None, None))
}

fn set_swarm_launch_model_effort(
    ws_id: uuid::Uuid,
    provider_id: &str,
    model: Option<String>,
    effort: Option<String>,
) {
    let norm_model = normalize_opt_str(model);
    let norm_effort = normalize_opt_str(effort);
    if let Ok(mut m) = SWARM_LAUNCH_MODELS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        if norm_model.is_none() && norm_effort.is_none() {
            m.remove(&(ws_id, provider_id.to_string()));
        } else {
            m.insert((ws_id, provider_id.to_string()), (norm_model, norm_effort));
        }
    }
}

fn get_swarm_launch_role(ws_id: uuid::Uuid) -> String {
    SWARM_LAUNCH_ROLES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .ok()
        .and_then(|m| m.get(&ws_id).cloned())
        .unwrap_or_else(|| "worker".to_string())
}

fn set_swarm_launch_role(ws_id: uuid::Uuid, role: &str) {
    let clean = match role.trim() {
        "coder" => "coder",
        "reviewer" => "reviewer",
        "lead" => "lead",
        _ => "worker",
    };
    if let Ok(mut m) = SWARM_LAUNCH_ROLES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        m.insert(ws_id, clean.to_string());
    }
}

fn swarm_role_label(role: &str) -> &'static str {
    match role {
        "coder" => "编码",
        "reviewer" => "审查",
        "lead" => "主控",
        _ => "协作",
    }
}

fn resolve_model_entry<'a>(
    models: &'a [arbiter_plugin::DiscoveredModel],
    model_id: &str,
) -> Option<&'a arbiter_plugin::DiscoveredModel> {
    let clean = model_id.trim();
    if clean.is_empty() {
        return None;
    }
    models.iter().find(|m| m.id == clean)
}

fn resolve_model_display_label(
    model: &arbiter_plugin::DiscoveredModel,
) -> Option<String> {
    model
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != model.id.as_str())
        .map(str::to_string)
}

fn pick_next_effort_for_model(
    model: &arbiter_plugin::DiscoveredModel,
    current_effort: Option<&str>,
    supports_effort: bool,
) -> Option<String> {
    if !supports_effort {
        return None;
    }
    if model.efforts.is_empty() {
        return current_effort
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
    if let Some(cur) = current_effort.map(str::trim).filter(|s| !s.is_empty())
        && model.efforts.iter().any(|e| e == cur)
    {
        return Some(cur.to_string());
    }
    model
        .default_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn truncate_model_badge(model: &str, max_chars: usize) -> String {
    let trimmed = model.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let prefix: String = trimmed.chars().take(max_chars).collect();
        format!("{prefix}...")
    }
}

/// 渲染 Multi-CLI 协同终端工作台（全宽单屏 / 双屏终端布局）
pub fn render_swarm_view(
    app: &mut ArbiterApp,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> impl IntoElement {
    let theme = cx.theme().clone();
    let Some(ws_id) = app.active_workspace_id else {
        return v_flex()
            .flex_1()
            .h_full()
            .items_center()
            .justify_center()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("请先在左侧选择或新建一个工作区"),
            )
            .into_any_element();
    };

    let terminals = app.hub.workspace_terminals(ws_id);
    if app.active_terminal.is_none()
        && let Some(first) = terminals.first()
    {
        app.activate_workspace_terminal(ws_id, Some(first.agent_name.clone()));
    }

    let available_providers = app.plugin_host.available_providers();
    let cur_provider = available_providers
        .iter()
        .find(|p| p.id == app.selected_provider_id)
        .or_else(|| available_providers.first())
        .cloned();
    if let Some(cp) = &cur_provider {
        app.selected_provider_id = cp.id.clone();
    }

    let is_broken = app.hub.is_circuit_broken(ws_id);
    let dirty_locked_agents: Vec<String> = terminals
        .iter()
        .filter(|t| t.is_alive() && t.is_draft_dirty_needs_manual_check())
        .map(|t| t.agent_name.clone())
        .collect();
    let cooldown_agents: Vec<String> = terminals
        .iter()
        .filter(|t| t.is_waiting_cooldown())
        .map(|t| t.agent_name.clone())
        .collect();
    let queued_peers: Vec<(String, usize)> = app
        .hub
        .list_peers(ws_id)
        .into_iter()
        .filter(|p| p.queued_messages > 0 && !cooldown_agents.iter().any(|c| c == &p.agent_name))
        .map(|p| (p.agent_name, p.queued_messages))
        .collect();
    let app_weak = cx.weak_entity();

    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let mut root = v_flex()
        .flex_1()
        .h_full()
        .overflow_hidden()
        .bg(theme.background);

    // 顶部清爽控制条：左侧当前激活会话状态指示 + 右侧收敛后的分裂新建与克制协同/抽屉开关组
    let cur_term = app
        .active_terminal
        .as_deref()
        .and_then(|name| terminals.iter().find(|t| t.agent_name == name))
        .or_else(|| terminals.first())
        .cloned();

    let mut top_bar = h_flex()
        .h(px(ui_tokens::TOOLBAR_H))
        .px_3()
        .gap_2()
        .overflow_hidden()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(theme.border)
        .bg(theme.sidebar);

    // 左侧：当前会话只读状态指示（多终端/会话切换已统一至左侧边栏）
    let active_status = if let Some(term) = cur_term {
        let name = term.agent_name.clone();
        let state = term.agent_state();
        let dot = ui_tokens::agent_state_color(state, &theme);
        let (agent_icon, agent_color) =
            ui_tokens::provider_icon_and_color(&term.provider_id, &theme);
        let role_badge: Option<(&'static str, Hsla)> = match term.role.as_str() {
            "coder" => Some(("编码", ui_tokens::semantic_info(&theme))),
            "reviewer" => Some(("审查", ui_tokens::semantic_warning(&theme))),
            "lead" => Some(("主控", ui_tokens::semantic_purple(&theme))),
            _ => None,
        };
        let display_title = term.display_title();
        let has_custom = term.custom_title().is_some();
        let is_ai_cli = term.provider_id != "shell";
        let is_exited = state == AgentState::Exited;
        let term_model = term.model();
        let term_effort = term.effort();
        let cached_term_models = if is_ai_cli {
            app.cached_models_for_provider(&term.provider_id)
        } else {
            Vec::new()
        };
        let term_model_label = term_model
            .as_deref()
            .and_then(|mid| resolve_model_entry(&cached_term_models, mid))
            .and_then(resolve_model_display_label);
        let model_pill = if is_ai_cli && (term_model.is_some() || term_effort.is_some()) {
            let tip_parts: Vec<String> = [
                term_model_label
                    .as_ref()
                    .map(|lbl| format!("展示名：{lbl}")),
                term_model.as_ref().map(|id| format!("真实 ID：{id}")),
                term_effort.as_ref().map(|ef| format!("推理强度：{ef}")),
            ]
            .into_iter()
            .flatten()
            .collect();
            let tip_text = tip_parts.join("\n");
            let mut pill = h_flex()
                .id("swarm-active-term-model-pill")
                .min_w(px(0.))
                .max_w(px(220.))
                .px_1p5()
                .py(px(1.))
                .gap_1()
                .items_center()
                .rounded(px(4.))
                .bg(theme.secondary)
                .border_1()
                .border_color(theme.border.opacity(0.7))
                .tooltip(move |window, cx| Tooltip::new(tip_text.clone()).build(window, cx));
            if let Some(lbl) = term_model_label {
                pill = pill.child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(truncate_model_badge(&lbl, 14)),
                );
            }
            if let Some(mid) = term_model {
                pill = pill.child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(truncate_model_badge(&mid, 16)),
                );
            }
            if let Some(eff) = term_effort {
                pill = pill.child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.primary)
                        .child(format!("· {eff}")),
                );
            }
            Some(pill)
        } else {
            None
        };
        let name_dbl = name.clone();
        let title_dbl = display_title.clone();
        let name_restart = name.clone();
        let name_copy = name.clone();
        let name_close = name.clone();

        h_flex()
            .id("swarm-active-term-header")
            .flex_1()
            .min_w(px(0.))
            .gap_1p5()
            .items_center()
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                if ev.click_count() >= 2 {
                    this.open_rename_modal(
                        RenameTarget::Terminal {
                            ws_id,
                            agent_name: name_dbl.clone(),
                            current_title: title_dbl.clone(),
                            has_custom,
                        },
                        window,
                        cx,
                    );
                }
            }))
            .child(
                div()
                    .w(px(20.))
                    .h(px(20.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .bg(agent_color.opacity(0.14))
                    .child(agent_icon.size(px(12.)).text_color(agent_color)),
            )
            .child(
                div()
                    .w(px(6.))
                    .h(px(6.))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(dot),
            )
            .when_some(role_badge, |el, (badge_lbl, badge_color)| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .px_1p5()
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(badge_color.opacity(0.14))
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(badge_color)
                        .child(badge_lbl),
                )
            })
            .child(
                div()
                    .min_w(px(0.))
                    .max_w(px(260.))
                    .truncate()
                    .whitespace_nowrap()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(if is_exited {
                        format!("{display_title} · 已退出")
                    } else {
                        display_title
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("@{name}")),
            )
            .when_some(model_pill, |el, pill| el.child(pill))
            .when(is_exited, |el| {
                el.child(
                    Button::new("swarm-active-restart")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::RotateCcw)
                        .tooltip("重新连接恢复此会话")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.restart_exited_terminal(ws_id, name_restart.clone(), window, cx);
                        })),
                )
            })
            .when(is_ai_cli, |el| {
                el.child(
                    Button::new("swarm-active-copy-sid")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Copy)
                        .tooltip("复制当前终端会话 ID")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.copy_terminal_session_id(ws_id, &name_copy, cx);
                        })),
                )
            })
            .child(
                Button::new("swarm-active-close")
                    .ghost()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::X)
                    .tooltip("关闭当前终端")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_terminal(ws_id, name_close.clone(), window, cx);
                    })),
            )
            .into_any_element()
    } else {
        h_flex()
            .flex_1()
            .min_w(px(0.))
            .gap_1p5()
            .items_center()
            .child(
                Icon::new(LucideIcon::SquareTerminal)
                    .size(px(13.))
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .whitespace_nowrap()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("暂无运行终端，点击右侧新建或在左侧边栏打开历史会话"),
            )
            .into_any_element()
    };

    top_bar = top_bar.child(active_status);

    // 右侧分组 1：新建启动（合并 Agent 下拉 + 角色 + Paseo 模型/推理强度 + 编辑模型 + 新建）
    let mut launch_group = h_flex().flex_shrink_0().gap_1p5().items_center();
    if let Some(cp) = cur_provider {
        let weak_cli = app_weak.clone();
        let (cp_icon, cp_color) = ui_tokens::provider_icon_and_color(&cp.id, &theme);
        let short_name = ui_tokens::provider_short_label(&cp.id, &cp.name).to_string();
        let cp_id_quick = cp.id.clone();
        let cp_name_quick = cp.name.clone();
        let cp_supports_model = provider_supports_model_flag(&cp);
        let cp_supports_effort = provider_supports_effort_flag(&cp);
        let (raw_quick_model, raw_quick_effort) = get_swarm_launch_model_effort(ws_id, &cp.id);
        let quick_model = if cp_supports_model {
            raw_quick_model
        } else {
            None
        };
        let quick_effort = if cp_supports_effort {
            raw_quick_effort
        } else {
            None
        };
        let quick_role = get_swarm_launch_role(ws_id);
        let quick_role_lbl = swarm_role_label(&quick_role);
        let cp_cached_models = app.cached_models_for_provider(&cp.id);
        let quick_model_label = quick_model
            .as_deref()
            .and_then(|mid| resolve_model_entry(&cp_cached_models, mid))
            .and_then(resolve_model_display_label);
        let quick_tip = {
            let mut lines = vec![format!("新建 {cp_name_quick} 会话（角色：{quick_role_lbl}）")];
            if let Some(ref m) = quick_model {
                if let Some(ref lbl) = quick_model_label {
                    lines.push(format!("模型：{lbl} ({m})"));
                } else {
                    lines.push(format!("模型：{m}"));
                }
            }
            if let Some(ref e) = quick_effort {
                lines.push(format!("推理强度：{e}"));
            }
            lines.join("\n")
        };
        let quick_badge = match (
            quick_model_label.as_deref().or(quick_model.as_deref()),
            quick_effort.as_deref(),
        ) {
            (Some(m), Some(e)) => Some(format!("{} · {e}", truncate_model_badge(m, 12))),
            (Some(m), None) => Some(truncate_model_badge(m, 14)),
            (None, Some(e)) => Some(e.to_string()),
            (None, None) => None,
        };
        let quick_model_click = quick_model.clone();
        let quick_effort_click = quick_effort.clone();
        let quick_role_click = quick_role.clone();
        let weak_open = weak_cli.clone();

        let split_btn = h_flex()
            .items_center()
            .rounded(px(6.))
            .bg(theme.secondary)
            .border_1()
            .border_color(theme.border)
            .overflow_hidden()
            .child(
                h_flex()
                    .id("swarm-split-spawn-primary")
                    .h(px(24.))
                    .pl_2()
                    .pr_1p5()
                    .gap_1()
                    .items_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.accent))
                    .tooltip(move |window, cx| Tooltip::new(quick_tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.spawn_terminal_with_role_and_model_effort(
                            ws_id,
                            &quick_role_click,
                            &cp_id_quick,
                            quick_model_click.clone(),
                            quick_effort_click.clone(),
                            cx,
                        );
                    }))
                    .child(cp_icon.size(px(12.)).text_color(cp_color))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(format!("+ {short_name}")),
                    )
                    .when(quick_role != "worker", |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(theme.primary)
                                .child(format!("· {quick_role_lbl}")),
                        )
                    })
                    .when_some(quick_badge, |el, badge| {
                        el.child(
                            div()
                                .max_w(px(110.))
                                .truncate()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("· {badge}")),
                        )
                    }),
            )
            .child(div().w(px(1.)).h(px(14.)).bg(theme.border))
            .child(
                Popover::new("swarm-cli-launch-popover")
                    .anchor(Anchor::TopRight)
                    .p_2()
                    .w(px(340.))
                    .on_open_change(move |open, _, cx| {
                        if *open
                            && let Some(ent) = weak_open.upgrade()
                        {
                            ent.update(cx, |this, cx| {
                                let pid = this.selected_provider_id.clone();
                                if !pid.is_empty() && pid != "shell" {
                                    this.trigger_model_discovery(&pid, false, cx);
                                }
                            });
                        }
                    })
                    .trigger(
                        Button::new("swarm-cli-dropdown")
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::ChevronDown)
                            .tooltip("选择 CLI、角色与模型启动 / 导入历史会话"),
                    )
                    .content(move |_, window, cx| {
                        let theme = cx.theme().clone();
                        let tokens = ui_tokens::UiTokens::from_theme(&theme);
                        let popover_weak = cx.entity().downgrade();
                        let Some(ent) = weak_cli.upgrade() else {
                            return div().into_any_element();
                        };
                        ent.update(cx, |this, app_cx| {
                            let providers = this.plugin_host.available_providers();
                            let active_provider = providers
                                .iter()
                                .find(|p| p.id == this.selected_provider_id)
                                .or_else(|| providers.first())
                                .cloned();
                            let mut col = v_flex().w_full().gap_1p5();

                            col = col.child(
                                div()
                                    .px_1()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.muted_foreground)
                                    .child("选择 CLI"),
                            );

                            if providers.is_empty() {
                                col = col.child(
                                    div()
                                        .px_2()
                                        .py_1()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("暂无已安装并启用的 Agent"),
                                );
                            } else {
                                let active_pid = active_provider
                                    .as_ref()
                                    .map(|p| p.id.as_str())
                                    .unwrap_or("");
                                let mut cli_list = v_flex().w_full().gap(px(2.));
                                for p in &providers {
                                    let is_cur = p.id == active_pid;
                                    let pid_c = p.id.clone();
                                    let (p_icon, p_color) =
                                        ui_tokens::provider_icon_and_color(&p.id, &theme);
                                    cli_list = cli_list.child(
                                        h_flex()
                                            .id(SharedString::from(format!(
                                                "swarm-launch-cli-{}",
                                                p.id
                                            )))
                                            .w_full()
                                            .h(px(26.))
                                            .px_2()
                                            .gap_1p5()
                                            .items_center()
                                            .rounded(px(ui_tokens::RADIUS_SM))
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
                                            .on_click(app_cx.listener(move |this, _, _, cx| {
                                                this.selected_provider_id = pid_c.clone();
                                                this.trigger_model_discovery(&pid_c, false, cx);
                                                cx.notify();
                                            }))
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
                                            .child(p_icon.size(px(12.)).text_color(p_color))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w(px(0.))
                                                    .truncate()
                                                    .text_xs()
                                                    .font_weight(if is_cur {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::NORMAL
                                                    })
                                                    .text_color(theme.foreground)
                                                    .child(p.name.clone()),
                                            ),
                                    );
                                }
                                col = col.child(cli_list);
                            }

                            let selected_role = get_swarm_launch_role(ws_id);
                            let mut role_pills = h_flex().flex_1().min_w(px(0.)).gap_1();
                            for (role_id, role_lbl) in SWARM_LAUNCH_ROLE_OPTIONS {
                                let is_sel = selected_role == role_id;
                                role_pills = role_pills.child(
                                    h_flex()
                                        .id(SharedString::from(format!(
                                            "swarm-launch-role-{role_id}"
                                        )))
                                        .flex_1()
                                        .h(px(22.))
                                        .px_1p5()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(ui_tokens::RADIUS_SM))
                                        .border_1()
                                        .border_color(if is_sel {
                                            theme.primary.opacity(0.6)
                                        } else {
                                            theme.border.opacity(0.6)
                                        })
                                        .bg(if is_sel {
                                            tokens.row_active
                                        } else {
                                            theme.transparent
                                        })
                                        .cursor_pointer()
                                        .hover(|s| {
                                            if is_sel {
                                                s.bg(tokens.row_active)
                                            } else {
                                                s.bg(tokens.row_hover)
                                            }
                                        })
                                        .text_xs()
                                        .font_weight(if is_sel {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(if is_sel {
                                            theme.primary
                                        } else {
                                            theme.foreground
                                        })
                                        .child(role_lbl)
                                        .on_click(app_cx.listener(move |_this, _, _, cx| {
                                            set_swarm_launch_role(ws_id, role_id);
                                            cx.notify();
                                        })),
                                );
                            }

                            col = col
                                .child(div().h(px(1.)).bg(theme.border.opacity(0.6)))
                                .child(
                                    h_flex()
                                        .w_full()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child("角色"),
                                        )
                                        .child(role_pills),
                                );

                            if let Some(ap) = active_provider {
                                let supports_model = provider_supports_model_flag(&ap);
                                let supports_effort = provider_supports_effort_flag(&ap);
                                let (raw_model, raw_effort) =
                                    get_swarm_launch_model_effort(ws_id, &ap.id);
                                let cur_model = if supports_model { raw_model } else { None };
                                let cur_effort = if supports_effort { raw_effort } else { None };
                                let cached_models = this.cached_models_for_provider(&ap.id);
                                let selected_entry = cur_model
                                    .as_deref()
                                    .and_then(|mid| resolve_model_entry(&cached_models, mid));
                                let model_efforts: Vec<String> = selected_entry
                                    .map(|m| m.efforts.clone())
                                    .unwrap_or_default();

                                let pid_model = ap.id.clone();
                                let model_picker = render_swarm_paseo_model_picker(
                                    "swarm-launch-model-picker",
                                    &ap.id,
                                    cur_model.as_deref(),
                                    cur_effort.as_deref(),
                                    supports_model,
                                    supports_effort,
                                    Some(popover_weak.clone()),
                                    this,
                                    window,
                                    app_cx,
                                    move |_app, picked_model, picked_effort, cb_cx| {
                                        set_swarm_launch_model_effort(
                                            ws_id,
                                            &pid_model,
                                            picked_model,
                                            picked_effort,
                                        );
                                        cb_cx.notify();
                                    },
                                );

                                let pid_edit = ap.id.clone();
                                let pop_edit = popover_weak.clone();
                                let edit_models_btn = Button::new("swarm-launch-edit-models")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .label("✎ 编辑模型")
                                    .tooltip("编辑当前 CLI 的模型清单、展示名与推理强度")
                                    .on_click(app_cx.listener(move |this, _, window, cx| {
                                        if let Some(pop) = pop_edit.upgrade() {
                                            let _ = pop.update(cx, |state, pop_cx| {
                                                state.dismiss(window, pop_cx);
                                            });
                                        }
                                        this.open_provider_models_editor(
                                            pid_edit.clone(),
                                            window,
                                            cx,
                                        );
                                    }));

                                let pid_launch = ap.id.clone();
                                let model_launch = cur_model.clone();
                                let effort_launch = cur_effort.clone();
                                let role_launch = selected_role.clone();
                                let pop_launch = popover_weak.clone();
                                let cur_display_label = selected_entry
                                    .and_then(resolve_model_display_label)
                                    .or_else(|| cur_model.clone());
                                let launch_label = match (
                                    cur_display_label.as_deref(),
                                    cur_effort.as_deref(),
                                ) {
                                    (Some(m), Some(e)) => format!(
                                        "新建 {} ({} · {e})",
                                        ap.name,
                                        truncate_model_badge(m, 14)
                                    ),
                                    (Some(m), None) => {
                                        format!(
                                            "新建 {} ({})",
                                            ap.name,
                                            truncate_model_badge(m, 16)
                                        )
                                    }
                                    (None, Some(e)) => {
                                        format!("新建 {} (推理:{e})", ap.name)
                                    }
                                    (None, None) => format!("新建 {} 会话", ap.name),
                                };

                                col = col
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .gap_1p5()
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child("模型"),
                                            )
                                            .child(
                                                div().flex_1().min_w(px(0.)).child(model_picker),
                                            )
                                            .when(ap.id != "shell", |el| el.child(edit_models_btn)),
                                    )
                                    .when(
                                        supports_effort
                                            && (!model_efforts.is_empty() || cur_effort.is_some()),
                                        |el| {
                                            let pid_eff_def = ap.id.clone();
                                            let mod_eff_def = cur_model.clone();
                                            let is_def_eff = cur_effort.is_none();
                                            let mut eff_pills =
                                                h_flex().flex_1().min_w(px(0.)).flex_wrap().gap_1();
                                            eff_pills = eff_pills.child(
                                                h_flex()
                                                    .id("swarm-launch-effort-default")
                                                    .h(px(20.))
                                                    .px_1p5()
                                                    .items_center()
                                                    .rounded(px(ui_tokens::RADIUS_SM))
                                                    .border_1()
                                                    .border_color(if is_def_eff {
                                                        theme.primary.opacity(0.6)
                                                    } else {
                                                        theme.border.opacity(0.6)
                                                    })
                                                    .bg(if is_def_eff {
                                                        tokens.row_active
                                                    } else {
                                                        theme.transparent
                                                    })
                                                    .cursor_pointer()
                                                    .hover(|s| {
                                                        if is_def_eff {
                                                            s.bg(tokens.row_active)
                                                        } else {
                                                            s.bg(tokens.row_hover)
                                                        }
                                                    })
                                                    .text_xs()
                                                    .text_color(if is_def_eff {
                                                        theme.primary
                                                    } else {
                                                        theme.muted_foreground
                                                    })
                                                    .child("默认")
                                                    .on_click(app_cx.listener(
                                                        move |_this, _, _, cx| {
                                                            set_swarm_launch_model_effort(
                                                                ws_id,
                                                                &pid_eff_def,
                                                                mod_eff_def.clone(),
                                                                None,
                                                            );
                                                            cx.notify();
                                                        },
                                                    )),
                                            );
                                            for eff in &model_efforts {
                                                let eff_val = eff.clone();
                                                let is_sel = cur_effort.as_deref() == Some(eff);
                                                let pid_eff = ap.id.clone();
                                                let mod_eff = cur_model.clone();
                                                eff_pills = eff_pills.child(
                                                    h_flex()
                                                        .id(SharedString::from(format!(
                                                            "swarm-launch-effort-{eff_val}"
                                                        )))
                                                        .h(px(20.))
                                                        .px_1p5()
                                                        .items_center()
                                                        .rounded(px(ui_tokens::RADIUS_SM))
                                                        .border_1()
                                                        .border_color(if is_sel {
                                                            theme.primary.opacity(0.6)
                                                        } else {
                                                            theme.border.opacity(0.6)
                                                        })
                                                        .bg(if is_sel {
                                                            tokens.row_active
                                                        } else {
                                                            theme.transparent
                                                        })
                                                        .cursor_pointer()
                                                        .hover(|s| {
                                                            if is_sel {
                                                                s.bg(tokens.row_active)
                                                            } else {
                                                                s.bg(tokens.row_hover)
                                                            }
                                                        })
                                                        .font_family("Menlo")
                                                        .text_xs()
                                                        .text_color(if is_sel {
                                                            theme.primary
                                                        } else {
                                                            theme.foreground
                                                        })
                                                        .child(eff_val.clone())
                                                        .on_click(app_cx.listener(
                                                            move |_this, _, _, cx| {
                                                                set_swarm_launch_model_effort(
                                                                    ws_id,
                                                                    &pid_eff,
                                                                    mod_eff.clone(),
                                                                    Some(eff_val.clone()),
                                                                );
                                                                cx.notify();
                                                            },
                                                        )),
                                                );
                                            }
                                            el.child(
                                                h_flex()
                                                    .w_full()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .text_xs()
                                                            .text_color(theme.muted_foreground)
                                                            .child("推理"),
                                                    )
                                                    .child(eff_pills),
                                            )
                                        },
                                    )
                                    .child(
                                        Button::new("swarm-launch-confirm-btn")
                                            .primary()
                                            .with_size(Size::Small)
                                            .w_full()
                                            .icon(LucideIcon::Plus)
                                            .label(launch_label)
                                            .on_click(app_cx.listener(
                                                move |this, _, window, cx| {
                                                    if let Some(pop) = pop_launch.upgrade() {
                                                        let _ = pop.update(cx, |state, pop_cx| {
                                                            state.dismiss(window, pop_cx)
                                                        });
                                                    }
                                                    this.spawn_terminal_with_role_and_model_effort(
                                                        ws_id,
                                                        &role_launch,
                                                        &pid_launch,
                                                        model_launch.clone(),
                                                        effort_launch.clone(),
                                                        cx,
                                                    );
                                                },
                                            )),
                                    );
                            }

                            let pop_sess = popover_weak.clone();
                            let pop_cfg = popover_weak.clone();
                            col = col
                                .child(div().h(px(1.)).bg(theme.border.opacity(0.6)))
                                .child(
                                    v_flex()
                                        .w_full()
                                        .gap(px(2.))
                                        .child(
                                            h_flex()
                                                .id("swarm-launch-import-sessions")
                                                .w_full()
                                                .h(px(26.))
                                                .px_2()
                                                .gap_1p5()
                                                .items_center()
                                                .rounded(px(ui_tokens::RADIUS_SM))
                                                .cursor_pointer()
                                                .hover(|s| s.bg(tokens.row_hover))
                                                .on_click(app_cx.listener(
                                                    move |this, _, window, cx| {
                                                        if let Some(pop) = pop_sess.upgrade() {
                                                            let _ = pop.update(
                                                                cx,
                                                                |state, pop_cx| {
                                                                    state.dismiss(window, pop_cx)
                                                                },
                                                            );
                                                        }
                                                        this.open_sessions_modal(window, cx);
                                                    },
                                                ))
                                                .child(
                                                    Icon::new(LucideIcon::Clock)
                                                        .size(px(12.))
                                                        .text_color(theme.muted_foreground),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.foreground)
                                                        .child("导入历史会话..."),
                                                ),
                                        )
                                        .child(
                                            h_flex()
                                                .id("swarm-launch-cli-settings")
                                                .w_full()
                                                .h(px(26.))
                                                .px_2()
                                                .gap_1p5()
                                                .items_center()
                                                .rounded(px(ui_tokens::RADIUS_SM))
                                                .cursor_pointer()
                                                .hover(|s| s.bg(tokens.row_hover))
                                                .on_click(app_cx.listener(
                                                    move |this, _, window, cx| {
                                                        if let Some(pop) = pop_cfg.upgrade() {
                                                            let _ = pop.update(
                                                                cx,
                                                                |state, pop_cx| {
                                                                    state.dismiss(window, pop_cx)
                                                                },
                                                            );
                                                        }
                                                        this.open_cli_settings(window, cx);
                                                    },
                                                ))
                                                .child(
                                                    Icon::new(LucideIcon::Settings)
                                                        .size(px(12.))
                                                        .text_color(theme.muted_foreground),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.foreground)
                                                        .child("管理与安装 Agent..."),
                                                ),
                                        ),
                                );

                            col.into_any_element()
                        })
                    }),
            );
        launch_group = launch_group.child(split_btn);
    } else {
        launch_group = launch_group.child(
            Button::new("swarm-cli-config-empty")
                .secondary()
                .with_size(Size::XSmall)
                .icon(LucideIcon::Settings)
                .label("配置 Agent")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_cli_settings(window, cx);
                })),
        );
    }

    launch_group = launch_group.child(
        Button::new("swarm-spawn-shell-btn")
            .secondary()
            .with_size(Size::XSmall)
            .icon(LucideIcon::SquareTerminal)
            .label("终端")
            .tooltip("新建系统交互式 Shell 终端")
            .on_click(cx.listener(|this, _, window, cx| {
                this.spawn_shell_terminal(window, cx);
            })),
    );

    // 右侧分组 2：双屏终端切换开关
    let is_dual_active = app.terminal_layout == TerminalLayout::Dual && terminals.len() >= 2;
    let show_split_btn = terminals.len() >= 2 || is_dual_active;
    let split_btn = Button::new("swarm-dual-split-btn")
        .with_size(Size::XSmall)
        .icon(LucideIcon::Columns2)
        .label(if is_dual_active {
            "退出分屏"
        } else {
            "分屏"
        })
        .tooltip("一键切换单屏 / 双屏终端布局");
    let split_btn = if is_dual_active {
        split_btn.secondary()
    } else {
        split_btn.ghost()
    };

    top_bar = top_bar.child(
        h_flex()
            .flex_shrink_0()
            .gap_2()
            .items_center()
            .child(launch_group)
            .when(show_split_btn, |el| {
                el.child(div().w(px(1.)).h(px(16.)).bg(theme.border))
                    .child(split_btn.on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_dual_terminal_layout(window, cx);
                    })))
            }),
    );
    root = root.child(top_bar);

    // 6 跳熔断横幅（语义柔和底色，明暗双模式高可读）
    if is_broken {
        let danger = ui_tokens::semantic_danger(&theme);
        root = root.child(
            h_flex()
                .px_3()
                .py_1p5()
                .gap_2()
                .items_center()
                .justify_between()
                .bg(ui_tokens::banner_danger_bg(&theme))
                .border_b_1()
                .border_color(danger.opacity(0.25))
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::TriangleAlert)
                                .size(px(13.))
                                .text_color(danger),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child("自动流转已暂停"),
                        ),
                )
                .child(
                    Button::new("swarm-reset-cb")
                        .primary()
                        .with_size(Size::XSmall)
                        .label("继续")
                        .on_click(cx.listener(move |this, _, _, _| {
                            this.hub.reset_circuit_breaker(ws_id);
                        })),
                ),
        );
    }

    // 草稿脏状态待人工确认锁定警示条（仅允许人工显式确认解锁，绝不自动清锁或丢消息）
    if !dirty_locked_agents.is_empty() {
        let active_name = app.active_terminal.as_deref();
        let target_dirty = active_name
            .and_then(|name| dirty_locked_agents.iter().find(|ag| ag.as_str() == name))
            .cloned()
            .unwrap_or_else(|| dirty_locked_agents[0].clone());
        let target_queued = queued_peers
            .iter()
            .find(|(ag, _)| ag == &target_dirty)
            .map(|(_, cnt)| *cnt)
            .unwrap_or(0);
        let dirty_msg = if dirty_locked_agents.len() == 1 {
            if target_queued > 0 {
                format!(
                    "@{target_dirty} 草稿状态待人工确认，已锁定投递（{target_queued} 条消息等待发送）"
                )
            } else {
                format!("@{target_dirty} 草稿状态待人工确认，已暂停自动与排队投递")
            }
        } else {
            format!(
                "@{} 草稿状态待人工确认，已锁定投递（当前操作 @{target_dirty}）",
                dirty_locked_agents.join(", @")
            )
        };
        let target_dirty_btn = target_dirty.clone();
        let danger = ui_tokens::semantic_danger(&theme);
        root = root.child(
            h_flex()
                .px_3()
                .py_1()
                .gap_2()
                .items_center()
                .justify_between()
                .bg(ui_tokens::banner_danger_bg(&theme))
                .border_b_1()
                .border_color(danger.opacity(0.25))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_1p5()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::TriangleAlert)
                                .size(px(13.))
                                .text_color(danger),
                        )
                        .child(
                            div()
                                .min_w(px(0.))
                                .truncate()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(dirty_msg),
                        ),
                )
                .child(
                    Button::new("swarm-clear-dirty-lock")
                        .primary()
                        .with_size(Size::XSmall)
                        .label("已人工确认草稿干净 · 解除锁定")
                        .tooltip("请先检查并清理终端输入框内残留草稿，再点击解除投递锁定")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.clear_terminal_draft_dirty_lock(
                                ws_id,
                                target_dirty_btn.clone(),
                                cx,
                            );
                        })),
                ),
        );
    }

    // 10s 打字防抢占冷却提示条
    if !cooldown_agents.is_empty() {
        let first_agent = cooldown_agents[0].clone();
        let warn = ui_tokens::semantic_warning(&theme);
        root = root.child(
            h_flex()
                .px_3()
                .py_1()
                .gap_2()
                .items_center()
                .justify_between()
                .bg(ui_tokens::banner_warning_bg(&theme))
                .border_b_1()
                .border_color(warn.opacity(0.25))
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(Icon::new(LucideIcon::Clock).size(px(13.)).text_color(warn))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(format!("@{} 有待注入消息", cooldown_agents.join(", @"))),
                        ),
                )
                .child(
                    Button::new("swarm-flush-cooldown")
                        .primary()
                        .with_size(Size::XSmall)
                        .label("立即注入")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            match this.hub.flush_pending_cooldown(ws_id, &first_agent) {
                                Ok(n) => {
                                    this.set_notice(false, format!("已立即注入 {n} 条队列消息"), cx)
                                }
                                Err(e) => this.set_notice(true, format!("注入失败: {e:#}"), cx),
                            }
                            cx.notify();
                        })),
                ),
        );
    }

    // 排队消息「一键立即发送」人工逃生阀横条
    if !queued_peers.is_empty() {
        let active_name = app.active_terminal.as_deref();
        let (target_agent, target_count) = active_name
            .and_then(|name| queued_peers.iter().find(|(ag, _)| ag == name))
            .cloned()
            .unwrap_or_else(|| queued_peers[0].clone());
        let target_term = terminals.iter().find(|t| t.agent_name == target_agent);
        let target_dirty_locked = target_term
            .as_ref()
            .is_some_and(|t| t.is_draft_dirty_needs_manual_check());
        let target_cold_timed_out = target_term
            .as_ref()
            .is_some_and(|t| t.is_cold_start_timed_out());
        let reason_tag = if target_dirty_locked {
            "（草稿待人工确认锁定）"
        } else if target_cold_timed_out && is_broken {
            "（冷启动超时 · 已熔断）"
        } else if target_cold_timed_out {
            "（冷启动超时）"
        } else if is_broken {
            "（已熔断）"
        } else {
            ""
        };
        let summary_text = if queued_peers.len() == 1 {
            format!("@{target_agent} 有 {target_count} 条待投递消息{reason_tag}")
        } else {
            let parts: Vec<String> = queued_peers
                .iter()
                .map(|(ag, cnt)| format!("@{ag}({cnt})"))
                .collect();
            format!("{} 有待投递消息{reason_tag}", parts.join(", "))
        };
        let target_btn = target_agent.clone();
        let target_tip = target_agent.clone();
        let deliver_tip = if target_dirty_locked {
            format!(
                "@{target_tip} 处于草稿待人工确认锁定，点击将提示先解除锁定（绝不丢失队列消息）"
            )
        } else {
            format!("立即出队并向 @{target_tip} 投递下一条待发消息")
        };
        root = root.child(
            h_flex()
                .px_3()
                .py_1()
                .gap_2()
                .items_center()
                .justify_between()
                .bg(tokens.info.bg)
                .border_b_1()
                .border_color(tokens.info.border)
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_1p5()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::SendHorizontal)
                                .size(px(13.))
                                .text_color(tokens.info.fg),
                        )
                        .child(
                            div()
                                .min_w(px(0.))
                                .truncate()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(summary_text),
                        ),
                )
                .child(
                    Button::new("swarm-force-deliver-queued")
                        .primary()
                        .with_size(Size::XSmall)
                        .label("一键立即发送")
                        .tooltip(deliver_tip)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let _ = this.force_deliver_next_queued(
                                ws_id,
                                target_btn.clone(),
                                cx,
                            );
                        })),
                ),
        );
    }

    // 中部：全宽终端工作区
    let visible_terms = select_visible_terminals(
        &terminals,
        app.active_terminal.as_deref(),
        app.terminal_layout,
        app.collab_pair_names.as_ref(),
    );

    let grid = if visible_terms.is_empty() {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(ui_tokens::empty_state_view(
                LucideIcon::SquareTerminal,
                "暂无运行中的终端",
                "",
                &theme,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .when(!available_providers.is_empty(), |el| {
                        el.child(
                            Button::new("empty-spawn-now")
                                .primary()
                                .with_size(Size::Small)
                                .icon(LucideIcon::Plus)
                                .label("新建 Agent")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.spawn_terminal_auto(None, window, cx);
                                })),
                        )
                        .child(
                            Button::new("empty-open-board")
                                .secondary()
                                .with_size(Size::Small)
                                .icon(LucideIcon::Kanban)
                                .label("打开看板")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.switch_main_tab(MainTab::Board, false, cx);
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new("empty-spawn-shell")
                            .secondary()
                            .with_size(Size::Small)
                            .icon(LucideIcon::SquareTerminal)
                            .label("打开终端")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.spawn_shell_terminal(window, cx);
                            })),
                    ),
            )
            .into_any_element()
    } else {
        match app.terminal_layout {
            TerminalLayout::Single => {
                let pane =
                    render_terminal_pane(app, &visible_terms[0], ws_id, false, &theme, window, cx);
                if tokens.is_dark {
                    pane.into_any_element()
                } else {
                    div()
                        .size_full()
                        .p_1p5()
                        .bg(tokens.terminal.outer_frame_bg)
                        .child(
                            div()
                                .size_full()
                                .rounded(px(ui_tokens::RADIUS_LG))
                                .overflow_hidden()
                                .border_1()
                                .border_color(tokens.terminal.outer_frame_border)
                                .child(pane),
                        )
                        .into_any_element()
                }
            }
            TerminalLayout::Dual => {
                let mut split = h_resizable("swarm-dual-grid");
                for t in visible_terms.iter().take(2) {
                    let pane = render_terminal_pane(app, t, ws_id, true, &theme, window, cx);
                    split = split.child(
                        resizable_panel()
                            .size_range(px(220.)..Pixels::MAX)
                            .child(div().size_full().overflow_hidden().p_0p5().child(pane)),
                    );
                }
                div()
                    .size_full()
                    .overflow_hidden()
                    .bg(tokens.terminal.split_track_bg)
                    .child(split)
                    .into_any_element()
            }
        }
    };

    root = root.child(div().flex_1().overflow_hidden().child(grid));

    root.into_any_element()
}

fn render_terminal_pane(
    app: &mut ArbiterApp,
    term: &Arc<ManagedTerminal>,
    ws_id: uuid::Uuid,
    show_pane_header: bool,
    theme: &gpui_kit::component::Theme,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> impl IntoElement {
    let agent_name = term.agent_name.clone();
    let display_title = term.display_title();
    let has_custom = term.custom_title().is_some();
    let is_ai_cli = term.provider_id != "shell";
    let term_state = term.agent_state();
    let pane_model = term.model();
    let pane_effort = term.effort();
    let pane_models = if show_pane_header && is_ai_cli && pane_model.is_some() {
        app.cached_models_for_provider(&term.provider_id)
    } else {
        Vec::new()
    };
    let pane_model_badge = if show_pane_header && is_ai_cli {
        pane_model.as_deref().map(|mid| {
            let lbl = resolve_model_entry(&pane_models, mid).and_then(resolve_model_display_label);
            let badge_txt = match (lbl.as_deref(), pane_effort.as_deref()) {
                (Some(l), Some(e)) => format!("{} · {e}", truncate_model_badge(l, 12)),
                (Some(l), None) => truncate_model_badge(l, 14),
                (None, Some(e)) => format!("{} · {e}", truncate_model_badge(mid, 12)),
                (None, None) => truncate_model_badge(mid, 14),
            };
            let tip_parts: Vec<String> = [
                lbl.map(|l| format!("展示名：{l}")),
                Some(format!("真实 ID：{mid}")),
                pane_effort.as_ref().map(|e| format!("推理强度：{e}")),
            ]
            .into_iter()
            .flatten()
            .collect();
            (badge_txt, tip_parts.join("\n"))
        })
    } else {
        None
    };
    let term_view = app.ensure_terminal_view(ws_id, term, cx);
    let fh = term_view.read(cx).focus_handle.clone();
    let has_kb_focus = fh.is_focused(window);
    term.set_focused(has_kb_focus);

    let tokens = ui_tokens::UiTokens::from_theme(theme);
    let term_pal = tokens.terminal;
    let agent_click = agent_name.clone();
    let agent_copy = agent_name.clone();
    let agent_rename = agent_name.clone();
    let title_rename = display_title.clone();
    let agent_close = agent_name.clone();
    let fh_click = fh.clone();

    let mut pane = v_flex()
        .id(SharedString::from(format!("term-pane-{agent_name}")))
        .flex_1()
        .h_full()
        .overflow_hidden()
        .bg(term_pal.canvas_bg)
        .when(show_pane_header, |el| {
            el.rounded(px(ui_tokens::RADIUS_MD))
                .border_1()
                .border_color(if has_kb_focus {
                    term_pal.pane_active_border
                } else {
                    term_pal.pane_border
                })
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                this.activate_workspace_terminal(ws_id, Some(agent_click.clone()));
                fh_click.focus(window, cx);
                cx.notify();
            }),
        );

    if show_pane_header {
        pane = pane.child(
            h_flex()
                .h(px(28.))
                .px_2p5()
                .flex_shrink_0()
                .items_center()
                .justify_between()
                .bg(term_pal.pane_header_bg)
                .border_b_1()
                .border_color(term_pal.pane_border)
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_1p5()
                        .items_center()
                        .child(
                            div()
                                .w(px(7.))
                                .h(px(7.))
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(ui_tokens::agent_state_color(term_state, theme)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(term_pal.fg_primary)
                                .truncate()
                                .child(display_title.clone()),
                        )
                        .when(display_title != agent_name, |el| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(term_pal.fg_muted)
                                    .child(format!("@{agent_name}")),
                            )
                        })
                        .when_some(pane_model_badge, |el, (badge, tip)| {
                            el.child(
                                div()
                                    .id(SharedString::from(format!("pane-model-{agent_name}")))
                                    .min_w(px(0.))
                                    .max_w(px(140.))
                                    .truncate()
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(term_pal.fg_muted)
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(tip.clone()).build(window, cx)
                                    })
                                    .child(badge),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .flex_shrink_0()
                        .items_center()
                        .when(is_ai_cli, |el| {
                            el.child(
                                div()
                                    .id(SharedString::from(format!("copy-sid-pane-{agent_name}")))
                                    .w(px(18.))
                                    .h(px(18.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .text_color(term_pal.fg_secondary)
                                    .hover(|s| {
                                        s.bg(term_pal.btn_hover_bg).text_color(term_pal.fg_primary)
                                    })
                                    .tooltip(|window, cx| {
                                        Tooltip::new("复制会话 ID").build(window, cx)
                                    })
                                    .child(Icon::new(LucideIcon::Copy).size(px(10.)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.copy_terminal_session_id(ws_id, &agent_copy, cx);
                                    })),
                            )
                        })
                        .child(
                            div()
                                .id(SharedString::from(format!("rename-pane-{agent_name}")))
                                .w(px(18.))
                                .h(px(18.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_sm()
                                .cursor_pointer()
                                .text_color(term_pal.fg_secondary)
                                .hover(|s| {
                                    s.bg(term_pal.btn_hover_bg).text_color(term_pal.fg_primary)
                                })
                                .tooltip(|window, cx| Tooltip::new("重命名终端").build(window, cx))
                                .child(Icon::new(LucideIcon::Pencil).size(px(10.)))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_rename_modal(
                                        RenameTarget::Terminal {
                                            ws_id,
                                            agent_name: agent_rename.clone(),
                                            current_title: title_rename.clone(),
                                            has_custom,
                                        },
                                        window,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("kill-{agent_close}")))
                                .w(px(18.))
                                .h(px(18.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_sm()
                                .cursor_pointer()
                                .text_color(term_pal.fg_secondary)
                                .hover(|s| {
                                    s.bg(tokens.danger.bg).text_color(tokens.danger.fg)
                                })
                                .child(Icon::new(LucideIcon::X).size(px(11.)))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.close_terminal(ws_id, agent_close.clone(), window, cx);
                                })),
                        ),
                ),
        );
    }

    pane.child(div().flex_1().overflow_hidden().child(term_view))
}

fn select_visible_terminals(
    all: &[Arc<ManagedTerminal>],
    active: Option<&str>,
    layout: TerminalLayout,
    collab_pair: Option<&(String, String)>,
) -> Vec<Arc<ManagedTerminal>> {
    if all.is_empty() {
        return Vec::new();
    }
    let want = match layout {
        TerminalLayout::Single => 1,
        TerminalLayout::Dual => 2,
    };
    let mut out = Vec::new();
    if let Some(a) = active
        && let Some(found) = all.iter().find(|t| t.agent_name == a)
    {
        out.push(found.clone());
    }
    if want == 2
        && let Some((seat_a, seat_b)) = collab_pair
        && let Some(first) = out.first()
    {
        let partner = if first.agent_name == *seat_a {
            Some(seat_b.as_str())
        } else if first.agent_name == *seat_b {
            Some(seat_a.as_str())
        } else {
            None
        };
        if let Some(p_name) = partner
            && let Some(found_partner) = all.iter().find(|t| t.agent_name == p_name)
        {
            out.push(found_partner.clone());
        }
    }
    for t in all {
        if out.len() >= want {
            break;
        }
        if !out.iter().any(|x| x.agent_name == t.agent_name) {
            out.push(t.clone());
        }
    }
    out
}

/// Paseo 风格可搜索模型与推理强度选择器（主标题展示名 + 等宽真实模型 ID + 可选 efforts + ✎ 编辑模型）
#[allow(clippy::too_many_arguments)]
fn render_swarm_paseo_model_picker(
    id_prefix: impl Into<String>,
    provider_id: &str,
    current_model: Option<&str>,
    current_effort: Option<&str>,
    model_flag_supported: bool,
    effort_flag_supported: bool,
    outer_popover: Option<WeakEntity<PopoverState>>,
    app: &mut ArbiterApp,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
    on_select: impl Fn(&mut ArbiterApp, Option<String>, Option<String>, &mut Context<ArbiterApp>)
        + Clone
        + 'static,
) -> AnyElement {
    let id_str: String = id_prefix.into();
    let pid = provider_id.trim().to_string();
    let cur_clean = current_model
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let cur_effort_clean = current_effort
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    if !model_flag_supported || pid.is_empty() || pid == "shell" {
        let tip = if pid == "shell" {
            "终端 Shell 不支持指定模型".to_string()
        } else {
            "该 CLI 不支持指定模型，将跟随 CLI 默认配置".to_string()
        };
        return div()
            .id(SharedString::from(format!("{id_str}-disabled-wrap")))
            .flex_shrink_0()
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(
                Button::new(SharedString::from(format!("{id_str}-btn")))
                    .secondary()
                    .with_size(Size::XSmall)
                    .disabled(true)
                    .label("跟随 CLI 默认"),
            )
            .into_any_element();
    }

    let cached_for_trigger = app.cached_models_for_provider(&pid);
    let cur_entry = cur_clean
        .as_deref()
        .and_then(|mid| resolve_model_entry(&cached_for_trigger, mid));
    let cur_display = cur_entry.and_then(resolve_model_display_label);
    let native_hint = detect_native_default_model(&pid);

    let trigger_label = match (&cur_display, &cur_clean, &cur_effort_clean, &native_hint) {
        (Some(lbl), Some(mid), Some(eff), _) => {
            format!(
                "{} · {} · {eff} ▾",
                truncate_model_badge(lbl, 12),
                truncate_model_badge(mid, 10)
            )
        }
        (Some(lbl), Some(_mid), None, _) => format!("{} ▾", truncate_model_badge(lbl, 18)),
        (None, Some(mid), Some(eff), _) => {
            format!("{} · {eff} ▾", truncate_model_badge(mid, 14))
        }
        (None, Some(mid), None, _) => format!("{} ▾", truncate_model_badge(mid, 18)),
        (_, None, Some(eff), Some(hint)) => {
            format!("默认 ({}) · {eff} ▾", truncate_model_badge(hint, 10))
        }
        (_, None, None, Some(hint)) => format!("默认 ({}) ▾", truncate_model_badge(hint, 14)),
        (_, None, Some(eff), None) => format!("跟随默认 · {eff} ▾"),
        (_, None, None, None) => "跟随 CLI 默认 ▾".to_string(),
    };
    let trigger_tip = match (&cur_display, &cur_clean, &cur_effort_clean, &native_hint) {
        (Some(lbl), Some(mid), Some(eff), _) => {
            format!("当前模型：{lbl}\n真实 ID：{mid}\n推理强度：{eff}")
        }
        (Some(lbl), Some(mid), None, _) => format!("当前模型：{lbl}\n真实 ID：{mid}"),
        (None, Some(mid), Some(eff), _) => format!("真实 ID：{mid}\n推理强度：{eff}"),
        (None, Some(mid), None, _) => format!("当前模型 ID：{mid}"),
        (_, None, _, Some(hint)) => format!("跟随 CLI 默认（本机默认：{hint}），点击切换"),
        (_, None, _, None) => "跟随 CLI 默认，点击选择模型".to_string(),
    };

    let win_id = window.window_handle().window_id();
    let key = (win_id, id_str.clone());
    let cb_rc: ModelEffortCallback = Rc::new(on_select.clone());
    let (search_input, popover_slot, effort_slot, supports_effort_slot, pid_slot) =
        SWARM_MODEL_PICKERS.with(|cell| {
            let mut map = cell.borrow_mut();
            if let Some(existing) = map.get(&key) {
                *existing.on_select.borrow_mut() = Some(cb_rc.clone());
                *existing.selected_effort.borrow_mut() = cur_effort_clean.clone();
                *existing.supports_effort.borrow_mut() = effort_flag_supported;
                *existing.provider_id.borrow_mut() = pid.clone();
                return (
                    existing.search_input.clone(),
                    existing.active_popover.clone(),
                    existing.selected_effort.clone(),
                    existing.supports_effort.clone(),
                    existing.provider_id.clone(),
                );
            }
            let input = cx.new(|cx| {
                InputState::new(window, cx).placeholder("搜索展示名或真实模型 ID...")
            });
            let on_select_slot = Rc::new(RefCell::new(Some(cb_rc)));
            let popover_slot: Rc<RefCell<Option<WeakEntity<PopoverState>>>> =
                Rc::new(RefCell::new(None));
            let effort_slot = Rc::new(RefCell::new(cur_effort_clean.clone()));
            let supports_effort_slot = Rc::new(RefCell::new(effort_flag_supported));
            let pid_slot = Rc::new(RefCell::new(pid.clone()));
            let on_select_cb = on_select_slot.clone();
            let popover_cb = popover_slot.clone();
            let effort_cb = effort_slot.clone();
            let supports_effort_cb = supports_effort_slot.clone();
            let pid_cb = pid_slot.clone();
            cx.subscribe_in(
                &input,
                window,
                move |this, input_ent, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => {
                        if let Some(pop_weak) =
                            popover_cb.borrow().as_ref().and_then(|w| w.upgrade())
                        {
                            pop_weak.update(cx, |_, cx| cx.notify());
                        }
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        // 回车仅选中匹配列表首项（严禁将搜索框自由文本直接透传为 --model）
                        let raw_query = input_ent.read(cx).value().to_string();
                        let query_terms: Vec<String> = raw_query
                            .trim()
                            .split_whitespace()
                            .map(|s| s.to_ascii_lowercase())
                            .collect();
                        let active_pid = pid_cb.borrow().clone();
                        let models = this.cached_models_for_provider(&active_pid);
                        let matched = models.into_iter().find(|m| {
                            if query_terms.is_empty() {
                                return true;
                            }
                            let id_lower = m.id.to_ascii_lowercase();
                            let name_lower = m
                                .name
                                .as_deref()
                                .unwrap_or("")
                                .to_ascii_lowercase();
                            query_terms.iter().all(|term| {
                                id_lower.contains(term.as_str())
                                    || name_lower.contains(term.as_str())
                            })
                        });
                        if let Some(m) = matched {
                            let next_effort = pick_next_effort_for_model(
                                &m,
                                effort_cb.borrow().as_deref(),
                                *supports_effort_cb.borrow(),
                            );
                            if let Some(pop_weak) =
                                popover_cb.borrow().as_ref().and_then(|w| w.upgrade())
                            {
                                pop_weak.update(cx, |pop_state, cx| {
                                    pop_state.dismiss(window, cx);
                                });
                            }
                            if let Some(cb) = on_select_cb.borrow().as_ref().cloned() {
                                cb(this, Some(m.id), next_effort, cx);
                            }
                            cx.notify();
                        }
                    }
                    _ => {}
                },
            )
            .detach();
            map.insert(
                key,
                SwarmModelPickerEntry {
                    search_input: input.clone(),
                    on_select: on_select_slot,
                    active_popover: popover_slot.clone(),
                    selected_effort: effort_slot.clone(),
                    supports_effort: supports_effort_slot.clone(),
                    provider_id: pid_slot.clone(),
                },
            );
            (
                input,
                popover_slot,
                effort_slot,
                supports_effort_slot,
                pid_slot,
            )
        });

    let _ = (effort_slot, supports_effort_slot, pid_slot);
    let search_focus_handle = search_input.read(cx).focus_handle(cx);
    let input_for_open = search_input.clone();
    let app_weak = cx.weak_entity();
    let weak_for_open = app_weak.clone();
    let pid_for_open = pid.clone();
    let popover_for_open = popover_slot.clone();

    let input_for_content = search_input.clone();
    let weak_for_content = app_weak;
    let pid_for_content = pid;
    let id_for_content = id_str.clone();
    let cur_for_content = cur_clean;
    let cur_effort_for_content = cur_effort_clean;
    let native_for_content = native_hint;
    let on_select_for_content = on_select;
    let popover_for_content = popover_slot;

    let trigger_btn = Button::new(SharedString::from(format!("{id_str}-btn")))
        .secondary()
        .with_size(Size::XSmall)
        .label(trigger_label)
        .tooltip(trigger_tip);

    div()
        .id(SharedString::from(format!("{id_str}-wrap")))
        .flex_shrink_0()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            Popover::new(SharedString::from(format!("{id_str}-popover")))
                .anchor(Anchor::TopLeft)
                .p_2()
                .w(px(360.))
                .track_focus(&search_focus_handle)
                .trigger(trigger_btn)
                .on_open_change(move |open, window, cx| {
                    if *open {
                        input_for_open.update(cx, |input, cx| {
                            input.set_value("", window, cx);
                            input.focus(window, cx);
                        });
                        if let Some(ent) = weak_for_open.upgrade() {
                            ent.update(cx, |this, cx| {
                                this.trigger_model_discovery(&pid_for_open, false, cx);
                            });
                        }
                    } else {
                        *popover_for_open.borrow_mut() = None;
                    }
                })
                .content(move |_, _, cx| {
                    *popover_for_content.borrow_mut() = Some(cx.entity().downgrade());
                    let theme = cx.theme().clone();
                    let tokens = ui_tokens::UiTokens::from_theme(&theme);
                    let raw_query = input_for_content.read(cx).value().to_string();
                    let trimmed_query = raw_query.trim().to_string();
                    let query_terms: Vec<String> = trimmed_query
                        .split_whitespace()
                        .map(|s| s.to_ascii_lowercase())
                        .collect();

                    let (models, is_inflight) = weak_for_content
                        .upgrade()
                        .map(|ent| {
                            let app_ref = ent.read(cx);
                            (
                                app_ref.cached_models_for_provider(&pid_for_content),
                                app_ref.is_model_discovery_inflight(&pid_for_content),
                            )
                        })
                        .unwrap_or_default();

                    let filtered_models: Vec<arbiter_plugin::DiscoveredModel> = models
                        .into_iter()
                        .filter(|m| {
                            if query_terms.is_empty() {
                                return true;
                            }
                            let id_lower = m.id.to_ascii_lowercase();
                            let name_lower = m
                                .name
                                .as_deref()
                                .unwrap_or("")
                                .to_ascii_lowercase();
                            query_terms.iter().all(|term| {
                                id_lower.contains(term.as_str())
                                    || name_lower.contains(term.as_str())
                            })
                        })
                        .collect();

                    let has_exact_match = !trimmed_query.is_empty()
                        && filtered_models.iter().any(|m| m.id == trimmed_query);
                    let can_use_custom_id = !trimmed_query.is_empty()
                        && !has_exact_match
                        && is_valid_cli_model_id_input(&trimmed_query);

                    let input_clear = input_for_content.clone();
                    let weak_refresh = weak_for_content.clone();
                    let pid_refresh = pid_for_content.clone();
                    let weak_edit = weak_for_content.clone();
                    let pid_edit = pid_for_content.clone();
                    let outer_pop_edit = outer_popover.clone();
                    let search_bar = h_flex()
                        .gap_1()
                        .items_center()
                        .pb_1p5()
                        .child(div().flex_1().child(Input::new(&input_for_content).small()))
                        .when(!trimmed_query.is_empty(), |el| {
                            el.child(
                                Button::new(SharedString::from(format!("{id_for_content}-clear")))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::X)
                                    .on_click(move |_, window, cx| {
                                        input_clear.update(cx, |input, cx| {
                                            input.set_value("", window, cx);
                                            input.focus(window, cx);
                                        });
                                    }),
                            )
                        })
                        .child(
                            Button::new(SharedString::from(format!("{id_for_content}-refresh")))
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::RefreshCw)
                                .disabled(is_inflight)
                                .label(if is_inflight { "刷新中" } else { "刷新" })
                                .tooltip("重新探测可用模型列表")
                                .on_click(move |_, _, cx| {
                                    if let Some(ent) = weak_refresh.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.trigger_model_discovery(&pid_refresh, true, cx);
                                        });
                                    }
                                }),
                        )
                        .child(
                            Button::new(SharedString::from(format!("{id_for_content}-edit")))
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("✎ 编辑模型")
                                .tooltip("编辑当前 Provider 模型清单与推理强度")
                                .on_click(cx.listener(move |state, _, window, cx| {
                                    state.dismiss(window, cx);
                                    if let Some(outer) =
                                        outer_pop_edit.as_ref().and_then(|w| w.upgrade())
                                    {
                                        outer.update(cx, |pop, pop_cx| pop.dismiss(window, pop_cx));
                                    }
                                    if let Some(ent) = weak_edit.upgrade() {
                                        ent.update(cx, |this, app_cx| {
                                            this.open_provider_models_editor(
                                                pid_edit.clone(),
                                                window,
                                                app_cx,
                                            );
                                        });
                                    }
                                })),
                        );

                    let is_default_cur = cur_for_content.is_none();
                    let weak_default = weak_for_content.clone();
                    let cb_default = on_select_for_content.clone();
                    let pinned_default_row = h_flex()
                        .id(SharedString::from(format!("{id_for_content}-default")))
                        .h(px(26.))
                        .flex_shrink_0()
                        .px_2()
                        .gap_1p5()
                        .items_center()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .bg(if is_default_cur {
                            tokens.row_active
                        } else {
                            theme.transparent
                        })
                        .hover(|s| {
                            if is_default_cur {
                                s.bg(tokens.row_active)
                            } else {
                                s.bg(tokens.row_hover)
                            }
                        })
                        .child(
                            div()
                                .w(px(12.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(is_default_cur, |el| {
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
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if is_default_cur {
                                    theme.primary
                                } else {
                                    theme.foreground
                                })
                                .child("跟随 CLI 默认"),
                        )
                        .when_some(native_for_content.clone(), |el, hint| {
                            el.child(
                                div()
                                    .max_w(px(140.))
                                    .truncate()
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(hint),
                            )
                        })
                        .on_click(cx.listener(move |state, _, window, cx| {
                            state.dismiss(window, cx);
                            if let Some(ent) = weak_default.upgrade() {
                                ent.update(cx, |this, cx| {
                                    cb_default(this, None, None, cx);
                                });
                            }
                        }));

                    let mut list_col = v_flex()
                        .id(SharedString::from(format!("{id_for_content}-scroll")))
                        .max_h(px(260.))
                        .overflow_y_scroll()
                        .gap(px(2.));

                    if can_use_custom_id {
                        let custom_id = trimmed_query.clone();
                        let weak_custom = weak_for_content.clone();
                        let cb_custom = on_select_for_content.clone();
                        list_col = list_col.child(
                            h_flex()
                                .id(SharedString::from(format!("{id_for_content}-custom")))
                                .h(px(26.))
                                .flex_shrink_0()
                                .px_2()
                                .gap_1p5()
                                .items_center()
                                .rounded(px(4.))
                                .cursor_pointer()
                                .hover(|s| s.bg(tokens.row_hover))
                                .child(
                                    Icon::new(LucideIcon::Plus)
                                        .size(px(11.))
                                        .text_color(theme.primary),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .truncate()
                                        .text_xs()
                                        .text_color(theme.primary)
                                        .child(format!("使用自定义模型 ID: {custom_id}")),
                                )
                                .on_click(cx.listener(move |state, _, window, cx| {
                                    state.dismiss(window, cx);
                                    if let Some(ent) = weak_custom.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            cb_custom(this, Some(custom_id.clone()), None, cx);
                                        });
                                    }
                                })),
                        );
                    }

                    if filtered_models.is_empty() {
                        let empty_msg = if is_inflight && trimmed_query.is_empty() {
                            "正在探测可用模型..."
                        } else if trimmed_query.is_empty() {
                            "暂无缓存模型，可点击「刷新」探测或「✎ 编辑模型」"
                        } else if can_use_custom_id {
                            "未匹配到缓存条目，可点击上方使用自定义模型 ID"
                        } else {
                            "未匹配到合法模型（自定义 ID 不可含空白或括号）"
                        };
                        list_col = list_col.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(empty_msg),
                        );
                    } else {
                        for (idx, m) in filtered_models.into_iter().enumerate() {
                            let is_cur = cur_for_content.as_deref() == Some(m.id.as_str());
                            let model_id = m.id.clone();
                            let display_name = resolve_model_display_label(&m);
                            let primary_title = display_name
                                .clone()
                                .unwrap_or_else(|| model_id.clone());
                            let next_effort_on_pick = pick_next_effort_for_model(
                                &m,
                                cur_effort_for_content.as_deref(),
                                effort_flag_supported,
                            );
                            let efforts_hint = if effort_flag_supported && !m.efforts.is_empty() {
                                Some(m.efforts.join("/"))
                            } else {
                                None
                            };
                            let tip_text = {
                                let mut lines = vec![primary_title.clone()];
                                lines.push(format!("真实 ID：{model_id}"));
                                if let Some(ref effs) = efforts_hint {
                                    lines.push(format!("可选推理：{effs}"));
                                }
                                if let Some(desc) = m
                                    .description
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                {
                                    lines.push(desc.to_string());
                                }
                                lines.join("\n")
                            };

                            let weak_item = weak_for_content.clone();
                            let cb_item = on_select_for_content.clone();
                            let pick_id = model_id.clone();
                            let efforts_for_row = if is_cur && effort_flag_supported {
                                m.efforts.clone()
                            } else {
                                Vec::new()
                            };

                            let mut row_col = v_flex()
                                .id(SharedString::from(format!(
                                    "{id_for_content}-item-{idx}"
                                )))
                                .flex_shrink_0()
                                .px_2()
                                .py_1()
                                .gap_1()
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
                                    Tooltip::new(tip_text.clone()).build(window, cx)
                                })
                                .on_click(cx.listener(move |state, _, window, cx| {
                                    state.dismiss(window, cx);
                                    if let Some(ent) = weak_item.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            cb_item(
                                                this,
                                                Some(pick_id.clone()),
                                                next_effort_on_pick.clone(),
                                                cx,
                                            );
                                        });
                                    }
                                }))
                                .child(
                                    h_flex()
                                        .w_full()
                                        .gap_1p5()
                                        .items_center()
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
                                            v_flex()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .child(
                                                    h_flex()
                                                        .w_full()
                                                        .gap_1p5()
                                                        .items_center()
                                                        .justify_between()
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w(px(0.))
                                                                .truncate()
                                                                .text_xs()
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(if is_cur {
                                                                    theme.primary
                                                                } else {
                                                                    theme.foreground
                                                                })
                                                                .child(primary_title),
                                                        )
                                                        .when_some(efforts_hint, |el, eh| {
                                                            el.child(
                                                                div()
                                                                    .flex_shrink_0()
                                                                    .text_xs()
                                                                    .text_color(
                                                                        theme.muted_foreground,
                                                                    )
                                                                    .child(eh),
                                                            )
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .min_w(px(0.))
                                                        .truncate()
                                                        .font_family("Menlo")
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child(model_id.clone()),
                                                ),
                                        ),
                                );

                            if !efforts_for_row.is_empty() {
                                let weak_eff_def = weak_for_content.clone();
                                let cb_eff_def = on_select_for_content.clone();
                                let mid_eff_def = model_id.clone();
                                let is_def_eff = cur_effort_for_content.is_none();
                                let mut eff_bar = h_flex()
                                    .pl(px(18.))
                                    .flex_wrap()
                                    .gap_1()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    });
                                eff_bar = eff_bar.child(
                                    h_flex()
                                        .id(SharedString::from(format!(
                                            "{id_for_content}-item-{idx}-eff-def"
                                        )))
                                        .h(px(18.))
                                        .px_1p5()
                                        .items_center()
                                        .rounded(px(3.))
                                        .border_1()
                                        .border_color(if is_def_eff {
                                            theme.primary.opacity(0.6)
                                        } else {
                                            theme.border.opacity(0.6)
                                        })
                                        .text_xs()
                                        .text_color(if is_def_eff {
                                            theme.primary
                                        } else {
                                            theme.muted_foreground
                                        })
                                        .child("默认")
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            if let Some(ent) = weak_eff_def.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    cb_eff_def(
                                                        this,
                                                        Some(mid_eff_def.clone()),
                                                        None,
                                                        cx,
                                                    );
                                                });
                                            }
                                        }),
                                );
                                for eff in efforts_for_row {
                                    let weak_eff = weak_for_content.clone();
                                    let cb_eff = on_select_for_content.clone();
                                    let mid_eff = model_id.clone();
                                    let eff_c = eff.clone();
                                    let is_eff_sel =
                                        cur_effort_for_content.as_deref() == Some(eff.as_str());
                                    eff_bar = eff_bar.child(
                                        h_flex()
                                            .id(SharedString::from(format!(
                                                "{id_for_content}-item-{idx}-eff-{eff}"
                                            )))
                                            .h(px(18.))
                                            .px_1p5()
                                            .items_center()
                                            .rounded(px(3.))
                                            .border_1()
                                            .border_color(if is_eff_sel {
                                                theme.primary.opacity(0.6)
                                            } else {
                                                theme.border.opacity(0.6)
                                            })
                                            .font_family("Menlo")
                                            .text_xs()
                                            .text_color(if is_eff_sel {
                                                theme.primary
                                            } else {
                                                theme.foreground
                                            })
                                            .child(eff_c.clone())
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                if let Some(ent) = weak_eff.upgrade() {
                                                    ent.update(cx, |this, cx| {
                                                        cb_eff(
                                                            this,
                                                            Some(mid_eff.clone()),
                                                            Some(eff_c.clone()),
                                                            cx,
                                                        );
                                                    });
                                                }
                                            }),
                                    );
                                }
                                row_col = row_col.child(eff_bar);
                            }

                            list_col = list_col.child(row_col);
                        }
                    }

                    v_flex()
                        .w_full()
                        .gap_1()
                        .child(search_bar)
                        .child(pinned_default_row)
                        .child(div().w_full().h(px(1.)).bg(theme.border.opacity(0.6)))
                        .child(list_col)
                }),
        )
        .into_any_element()
}
