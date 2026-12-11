use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use arbiter_swarm::{AgentState, ManagedTerminal};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::state::{ArbiterApp, MainTab, RenameTarget, TerminalLayout};
use crate::terminal_view::TerminalBroadcast;
use crate::ui_tokens;

static SWARM_LAUNCH_MODELS: OnceLock<Mutex<HashMap<(uuid::Uuid, String), Option<String>>>> =
    OnceLock::new();

fn get_swarm_launch_model(ws_id: uuid::Uuid, provider_id: &str) -> Option<String> {
    SWARM_LAUNCH_MODELS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .ok()
        .and_then(|m| m.get(&(ws_id, provider_id.to_string())).cloned())
        .flatten()
}

fn set_swarm_launch_model(ws_id: uuid::Uuid, provider_id: &str, model: Option<String>) {
    let normalized = model
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Ok(mut m) = SWARM_LAUNCH_MODELS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        if let Some(val) = normalized {
            m.insert((ws_id, provider_id.to_string()), Some(val));
        } else {
            m.remove(&(ws_id, provider_id.to_string()));
        }
    }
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
) -> (AnyElement, Vec<Arc<ManagedTerminal>>) {
    let theme = cx.theme().clone();
    let Some(ws_id) = app.active_workspace_id else {
        return (
            v_flex()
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
                .into_any_element(),
            Vec::new(),
        );
    };

    let terminals = app.hub.workspace_terminals(ws_id);
    if app.active_terminal.is_none()
        && let Some(first) = terminals.first()
    {
        app.activate_workspace_terminal(ws_id, Some(first.agent_name.clone()));
    }
    let visible_terms = select_visible_terminals(
        &terminals,
        app.active_terminal.as_deref(),
        app.terminal_layout,
        app.collab_pair_names.as_ref(),
    );
    let broadcasting = cx
        .try_global::<TerminalBroadcast>()
        .is_some_and(|state| state.matches(&visible_terms));
    if !broadcasting
        && cx
            .try_global::<TerminalBroadcast>()
            .is_some_and(|state| !state.targets.is_empty())
    {
        cx.set_global(TerminalBroadcast::default());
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
    let cooldown_agents: Vec<String> = terminals
        .iter()
        .filter(|t| t.is_waiting_cooldown())
        .map(|t| t.agent_name.clone())
        .collect();
    let submission_reviews = app.hub.pending_submission_review_agents(ws_id);
    let queued_peers: Vec<(String, usize)> = app
        .hub
        .list_peers(ws_id)
        .into_iter()
        .filter(|peer| {
            peer.queued_messages > 0
                && !cooldown_agents.contains(&peer.agent_name)
                && !submission_reviews.contains(&peer.agent_name)
        })
        .map(|p| (p.agent_name, p.queued_messages))
        .collect();
    let submission_review = app
        .active_terminal
        .as_ref()
        .and_then(|name| submission_reviews.iter().find(|agent| *agent == name))
        .or_else(|| submission_reviews.first())
        .cloned();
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

    // 右侧分组 1：新建启动（合并 Agent 下拉 + 选模型 + 新建 + 导入会话为一体的 Split Button + 终端按钮）
    let mut launch_group = h_flex().flex_shrink_0().gap_1p5().items_center();
    if let Some(cp) = cur_provider {
        let weak_cli = app_weak.clone();
        let (cp_icon, cp_color) = ui_tokens::provider_icon_and_color(&cp.id, &theme);
        let short_name = ui_tokens::provider_short_label(&cp.id, &cp.name).to_string();
        let cp_id_quick = cp.id.clone();
        let cp_name_quick = cp.name.clone();
        let cp_supports_model = crate::state::provider_supports_model_flag(&cp);
        let quick_model = if cp_supports_model {
            get_swarm_launch_model(ws_id, &cp.id)
        } else {
            None
        };
        let quick_tip = match &quick_model {
            Some(m) => format!("新建 {cp_name_quick} 会话（模型: {m}）"),
            None => format!("新建 {cp_name_quick} 会话"),
        };
        let quick_model_badge = quick_model.as_deref().map(|m| truncate_model_badge(m, 14));
        let quick_model_click = quick_model.clone();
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
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if quick_model_click.is_some() {
                            this.spawn_terminal_auto_with_model(
                                ws_id,
                                &cp_id_quick,
                                quick_model_click.clone(),
                                cx,
                            );
                        } else {
                            this.spawn_terminal_auto(None, window, cx);
                        }
                    }))
                    .child(cp_icon.size(px(12.)).text_color(cp_color))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(format!("+ {short_name}")),
                    )
                    .when_some(quick_model_badge, |el, badge| {
                        el.child(
                            div()
                                .max_w(px(96.))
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
                    .w(px(300.))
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
                            .tooltip("选择 CLI 与模型启动 / 导入历史会话"),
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

                            if let Some(ap) = active_provider {
                                let supports_model =
                                    crate::state::provider_supports_model_flag(&ap);
                                let cur_model = if supports_model {
                                    get_swarm_launch_model(ws_id, &ap.id)
                                } else {
                                    None
                                };
                                let pid_model = ap.id.clone();
                                let model_picker = crate::modals::render_searchable_model_picker(
                                    "swarm-launch-model-picker",
                                    &ap.id,
                                    cur_model.as_deref(),
                                    supports_model,
                                    this,
                                    window,
                                    app_cx,
                                    move |_app, picked_model, cb_cx| {
                                        set_swarm_launch_model(ws_id, &pid_model, picked_model);
                                        cb_cx.notify();
                                    },
                                );
                                let pid_launch = ap.id.clone();
                                let model_launch = cur_model.clone();
                                let pop_launch = popover_weak.clone();
                                let launch_label = match &cur_model {
                                    Some(m) => {
                                        format!("新建 {} ({})", ap.name, truncate_model_badge(m, 16))
                                    }
                                    None => format!("新建 {} 会话", ap.name),
                                };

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
                                                    .child("模型"),
                                            )
                                            .child(
                                                div().flex_1().min_w(px(0.)).child(model_picker),
                                            ),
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
                                                    this.spawn_terminal_auto_with_model(
                                                        ws_id,
                                                        &pid_launch,
                                                        model_launch.clone(),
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
            })
            .when(
                visible_terms.len() > 1 && visible_terms.iter().all(|term| term.is_alive()),
                |el| {
                    let targets = visible_terms.iter().map(Arc::downgrade).collect::<Vec<_>>();
                    let button = Button::new("terminal-broadcast")
                        .with_size(Size::XSmall)
                        .label(if broadcasting {
                            "停止广播输入"
                        } else {
                            "广播输入"
                        });
                    el.child(
                        if broadcasting {
                            button.secondary()
                        } else {
                            button.ghost()
                        }
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.set_global(TerminalBroadcast {
                                targets: if broadcasting {
                                    Vec::new()
                                } else {
                                    targets.clone()
                                },
                            });
                            cx.notify();
                        })),
                    )
                },
            ),
    );
    root = root.child(top_bar);
    if broadcasting {
        let danger = ui_tokens::semantic_danger(&theme);
        root = root.child(
            div()
                .px_3()
                .py_1()
                .text_xs()
                .text_color(danger)
                .bg(danger.opacity(0.12))
                .child("广播输入中 · 键盘输入将同步到两个终端"),
        );
    }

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
                                    this.set_notice(false, format!("已请求投递 {n} 条队列消息"), cx)
                                }
                                Err(e) => this.set_notice(true, format!("注入失败: {e:#}"), cx),
                            }
                        })),
                ),
        );
    }

    // 排队消息「立即投递」人工逃生阀横条
    if let Some(agent) = submission_review {
        let copy_agent = agent.clone();
        let warning = ui_tokens::semantic_warning(&theme);
        root = root.child(
            h_flex()
                .px_3()
                .py_1()
                .gap_2()
                .items_center()
                .justify_between()
                .bg(ui_tokens::banner_warning_bg(&theme))
                .border_b_1()
                .border_color(warning.opacity(0.25))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.foreground)
                        .child(format!("@{agent} 有消息提交待确认，已暂停后续投递")),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("swarm-copy-unconfirmed-message")
                                .with_size(Size::XSmall)
                                .label("复制原消息")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(text) = this
                                        .hub
                                        .pending_submission_review_message(ws_id, &copy_agent)
                                    {
                                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                                    }
                                })),
                        )
                        .child(
                            Button::new("swarm-resolve-unconfirmed-message")
                                .with_size(Size::XSmall)
                                .label("标记已处理")
                                .tooltip("提交或清除终端草稿后，移除此记录并恢复队列")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Err(error) = this.hub.resolve_pending_submission(ws_id, &agent) {
                                        this.set_notice(true, format!("处理待确认消息失败: {error:#}"), cx);
                                    }
                                    cx.notify();
                                })),
                        ),
                ),
        );
    } else if !queued_peers.is_empty() {
        let active_name = app.active_terminal.as_deref();
        let (target_agent, target_count) = active_name
            .and_then(|name| queued_peers.iter().find(|(ag, _)| ag == name))
            .cloned()
            .unwrap_or_else(|| queued_peers[0].clone());
        let summary_text = if queued_peers.len() == 1 {
            format!("@{target_agent} 有 {target_count} 条排队消息等待投递")
        } else {
            let parts: Vec<String> = queued_peers
                .iter()
                .map(|(ag, cnt)| format!("@{ag}({cnt})"))
                .collect();
            format!("{} 有排队消息等待投递", parts.join(", "))
        };
        let target_btn = target_agent.clone();
        let target_tip = target_agent.clone();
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
                        .gap_1p5()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::SendHorizontal)
                                .size(px(13.))
                                .text_color(tokens.info.fg),
                        )
                        .child(
                            div()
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
                        .label("立即投递")
                        .tooltip(format!("立即出队并向 @{target_tip} 投递下一条排队消息"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            match this.hub.force_deliver_next_queued(ws_id, &target_btn) {
                                Ok(true) => this.set_notice(
                                    false,
                                    format!("已请求向 @{target_btn} 投递 1 条排队消息"),
                                    cx,
                                ),
                                Ok(false) => this.set_notice(
                                    false,
                                    format!("@{target_btn} 当前无待投递队列消息或终端已离线"),
                                    cx,
                                ),
                                Err(e) => {
                                    this.set_notice(true, format!("立即投递失败: {e:#}"), cx)
                                }
                            }
                            cx.notify();
                        })),
                ),
        );
    }

    // 中部：全宽终端工作区
    let grid = if visible_terms.is_empty() {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(ui_tokens::empty_state_view(
                LucideIcon::SquareTerminal,
                "暂无运行中的终端",
                "新建 AI Agent 会话或交互式终端即可开始协同开发，也可随时切换到看板规划任务。",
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
                let pane = render_terminal_pane(
                    app,
                    &visible_terms[0],
                    ws_id,
                    false,
                    false,
                    &theme,
                    window,
                    cx,
                );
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
                    let pane =
                        render_terminal_pane(app, t, ws_id, true, broadcasting, &theme, window, cx);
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

    (root.into_any_element(), visible_terms)
}

fn render_terminal_pane(
    app: &mut ArbiterApp,
    term: &Arc<ManagedTerminal>,
    ws_id: uuid::Uuid,
    show_pane_header: bool,
    broadcasting: bool,
    theme: &gpui_kit::component::Theme,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> impl IntoElement {
    let agent_name = term.agent_name.clone();
    let display_title = term.display_title();
    let has_custom = term.custom_title().is_some();
    let is_ai_cli = term.provider_id != "shell";
    let term_state = term.agent_state();
    let term_view = app.ensure_terminal_view(ws_id, term, cx);
    let fh = term_view.read(cx).focus_handle.clone();
    let has_kb_focus = window.is_window_active() && fh.is_focused(window);

    let tokens = ui_tokens::UiTokens::from_theme(theme);
    let palette = ui_tokens::terminal_theme_palette(&app.terminal_prefs.theme_id, tokens.is_dark);
    let term_pal = tokens.terminal.with_terminal_theme(palette);
    let dim_pane = app.terminal_prefs.dim_inactive_panes && show_pane_header && !has_kb_focus;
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
        .when(broadcasting, |el| {
            el.border_2().border_color(tokens.danger.fg)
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

    pane.child(
        div()
            .relative()
            .flex_1()
            .overflow_hidden()
            .child(term_view)
            .when(dim_pane, |el| {
                el.child(div().absolute().inset_0().bg(rgb(0x000000).opacity(0.12)))
            }),
    )
}

pub(crate) fn select_visible_terminals(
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
