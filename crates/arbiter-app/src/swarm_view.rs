use std::sync::Arc;

use arbiter_plugin::OpenSpecArtifactStatus;
use arbiter_swarm::{
    AgentState, FlowMode, FlowTask, ManagedTerminal, SwarmTaskStatus, WorkspaceFlowConfig,
    is_task_blocked, unblocked_next_todo,
};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::state::{
    ArbiterApp, BoardSessionChoice, BoardSubView, DispatchTarget, MainTab, RenameTarget,
    TerminalLayout,
};
use crate::ui_tokens;

/// 渲染 Multi-CLI 协同终端工作台（单屏/协同开发分屏 + 精简任务看板 + 一行派单栏）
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
    let cooldown_agents: Vec<String> = terminals
        .iter()
        .filter(|t| t.is_waiting_cooldown())
        .map(|t| t.agent_name.clone())
        .collect();
    let events = if app.show_timeline && app.show_swarm_timeline_fold {
        app.hub.timeline_events(ws_id)
    } else {
        Vec::new()
    };
    let flow_cfg = app.hub.workspace_flow_config(ws_id);
    let flow_tasks = app.active_flow_tasks(ws_id);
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

    // 右侧分组 1：新建启动（合并 Agent 下拉 + 新建 + 导入会话为一体的 Split Button + 终端按钮）
    let mut launch_group = h_flex().flex_shrink_0().gap_1p5().items_center();
    if let Some(cp) = cur_provider {
        let weak_cli = app_weak.clone();
        let (cp_icon, cp_color) = ui_tokens::provider_icon_and_color(&cp.id, &theme);
        let short_name = ui_tokens::provider_short_label(&cp.id, &cp.name).to_string();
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
                    .tooltip(move |window, cx| {
                        Tooltip::new(format!("新建 {} 会话", cp.name)).build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.spawn_terminal_auto(None, window, cx);
                    }))
                    .child(cp_icon.size(px(12.)).text_color(cp_color))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(format!("+ {short_name}")),
                    ),
            )
            .child(div().w(px(1.)).h(px(14.)).bg(theme.border))
            .child(
                Button::new("swarm-cli-dropdown")
                    .ghost()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::ChevronDown)
                    .tooltip("选择或启动其他 Agent / 导入历史会话")
                    .dropdown_menu(move |mut menu, _, cx| {
                        let providers = weak_cli
                            .upgrade()
                            .map(|e| e.read(cx).plugin_host.available_providers())
                            .unwrap_or_default();
                        let cur_id = weak_cli
                            .upgrade()
                            .map(|e| e.read(cx).selected_provider_id.clone())
                            .unwrap_or_default();
                        if providers.is_empty() {
                            menu = menu.item(
                                PopupMenuItem::new("暂无已安装并启用的 Agent").disabled(true),
                            );
                        } else {
                            for p in providers {
                                let pid = p.id.clone();
                                let label = format!("新建 {} 会话", p.name);
                                let checked = pid == cur_id;
                                let w = weak_cli.clone();
                                menu =
                                    menu.item(PopupMenuItem::new(label).checked(checked).on_click(
                                        move |_, window, cx| {
                                            if let Some(ent) = w.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    this.spawn_terminal_auto(
                                                        Some(pid.clone()),
                                                        window,
                                                        cx,
                                                    );
                                                });
                                            }
                                        },
                                    ));
                            }
                        }
                        let w_sess = weak_cli.clone();
                        let w_cfg = weak_cli.clone();
                        menu.separator()
                            .item(
                                PopupMenuItem::new("导入历史会话...")
                                    .icon(LucideIcon::Clock)
                                    .on_click(move |_, window, cx| {
                                        if let Some(ent) = w_sess.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.open_sessions_modal(window, cx);
                                            });
                                        }
                                    }),
                            )
                            .item(
                                PopupMenuItem::new("管理与安装 Agent...")
                                    .icon(LucideIcon::Settings)
                                    .on_click(move |_, window, cx| {
                                        if let Some(ent) = w_cfg.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.open_cli_settings(window, cx);
                                            });
                                        }
                                    }),
                            )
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

    // 右侧分组 2：分屏与 Spec 速览抽屉开关
    let is_dual_active = app.terminal_layout == TerminalLayout::Dual && terminals.len() >= 2;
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

    let done_cnt = flow_tasks
        .iter()
        .filter(|t| t.status == SwarmTaskStatus::Done)
        .count();
    let rev_cnt = flow_tasks
        .iter()
        .filter(|t| t.status == SwarmTaskStatus::Review)
        .count();
    let spec_pill_label = match (&flow_cfg.mode, &flow_cfg.active_change) {
        (FlowMode::Scratch, _) if flow_tasks.is_empty() => "Spec 协同".to_string(),
        (FlowMode::Scratch, _) => format!("临时任务 · {done_cnt}/{}", flow_tasks.len()),
        (_, Some(chg)) => {
            let short_chg = if chg.chars().count() > 24 {
                let s: String = chg.chars().take(23).collect();
                format!("{s}…")
            } else {
                chg.clone()
            };
            if rev_cnt > 0 {
                format!("{short_chg} · 待审 {rev_cnt}")
            } else if !flow_tasks.is_empty() {
                format!("{short_chg} · {done_cnt}/{}", flow_tasks.len())
            } else {
                short_chg
            }
        }
        _ => "Spec 协同".to_string(),
    };
    let spec_btn = Button::new("swarm-spec-drawer-btn")
        .with_size(Size::XSmall)
        .icon(LucideIcon::Kanban)
        .label(spec_pill_label)
        .tooltip("展开右侧 Spec 速览抽屉（完整规划与任务编排请切到顶栏「看板」）");
    let spec_btn = if app.show_timeline {
        spec_btn.secondary()
    } else {
        spec_btn.ghost()
    };

    let mode_group = h_flex()
        .flex_shrink_0()
        .gap_1()
        .items_center()
        .when(terminals.len() >= 2 || is_dual_active, |el| {
            el.child(split_btn.on_click(cx.listener(|this, _, window, cx| {
                this.toggle_dual_terminal_layout(window, cx);
            })))
        })
        .child(spec_btn.on_click(cx.listener(|this, _, _, cx| {
            this.toggle_openspec_drawer(cx);
        })));

    top_bar = top_bar.child(
        h_flex()
            .flex_shrink_0()
            .gap_2()
            .items_center()
            .child(launch_group)
            .child(div().w(px(1.)).h(px(16.)).bg(theme.border))
            .child(mode_group),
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
                        })),
                ),
        );
    }

    // 中部：可拖拽终端网格 + 右侧可拖拽协同看板与记录抽屉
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

    let drawer = render_spec_quick_drawer(app, ws_id, &flow_cfg, &flow_tasks, &events, &theme, cx);

    let center = h_resizable("swarm-center-timeline-split")
        .child(
            resizable_panel()
                .size_range(px(280.)..Pixels::MAX)
                .child(div().size_full().overflow_hidden().child(grid)),
        )
        .child(
            resizable_panel()
                .size(px(380.))
                .size_range(px(300.)..px(680.))
                .visible(app.show_timeline)
                .child(
                    div()
                        .size_full()
                        .overflow_hidden()
                        .border_l_1()
                        .border_color(theme.border)
                        .bg(theme.sidebar)
                        .child(drawer),
                ),
        );

    root = root.child(div().flex_1().overflow_hidden().child(center));

    // 底部极简快捷指令栏（多终端或有任务时显示，单终端纯聊天全屏无遮挡）
    let show_collab_bar = !terminals.is_empty()
        && (app.terminal_layout == TerminalLayout::Dual
            || terminals.len() >= 2
            || !flow_tasks.is_empty());
    if show_collab_bar {
        let route_label = match &app.dispatch_target {
            DispatchTarget::Auto => "自动 (当前终端)".to_string(),
            DispatchTarget::BroadcastAll => "全员 (@all)".to_string(),
            DispatchTarget::Direct(name) => format!("@{name}"),
        };
        let online_agents: Vec<String> = terminals.iter().map(|t| t.agent_name.clone()).collect();
        let dispatch_weak = cx.weak_entity();
        let cur_target = app.dispatch_target.clone();

        root = root.child(
            h_flex()
                .border_t_1()
                .border_color(theme.border)
                .bg(theme.sidebar)
                .px_3()
                .py_1p5()
                .gap_2()
                .items_center()
                .child(
                    Button::new("dispatch-target-btn")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Users)
                        .label(route_label)
                        .dropdown_menu(move |menu, _, _| {
                            let w_auto = dispatch_weak.clone();
                            let w_all = dispatch_weak.clone();
                            let mut menu = menu
                                .item(
                                    PopupMenuItem::new("自动 (当前终端)")
                                        .checked(cur_target == DispatchTarget::Auto)
                                        .on_click(move |_, _, cx| {
                                            if let Some(ent) = w_auto.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    this.dispatch_target = DispatchTarget::Auto;
                                                    cx.notify();
                                                });
                                            }
                                        }),
                                )
                                .item(
                                    PopupMenuItem::new("全员广播 (@all)")
                                        .checked(cur_target == DispatchTarget::BroadcastAll)
                                        .on_click(move |_, _, cx| {
                                            if let Some(ent) = w_all.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    this.dispatch_target =
                                                        DispatchTarget::BroadcastAll;
                                                    cx.notify();
                                                });
                                            }
                                        }),
                                );
                            if !online_agents.is_empty() {
                                menu = menu.separator();
                            }
                            for agent in &online_agents {
                                let name = agent.clone();
                                let w_agent = dispatch_weak.clone();
                                let checked = cur_target == DispatchTarget::Direct(name.clone());
                                menu = menu.item(
                                    PopupMenuItem::new(format!("@{name}"))
                                        .checked(checked)
                                        .on_click(move |_, _, cx| {
                                            if let Some(ent) = w_agent.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    this.dispatch_target =
                                                        DispatchTarget::Direct(name.clone());
                                                    cx.notify();
                                                });
                                            }
                                        }),
                                );
                            }
                            menu
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .child(Input::new(&app.dispatch_input).small()),
                )
                .child(
                    Button::new("dispatch-send-btn")
                        .primary()
                        .with_size(Size::Small)
                        .icon(LucideIcon::SendHorizontal)
                        .label("发送")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.dispatch_message_from_bar(window, cx);
                        })),
                ),
        );
    }

    root.into_any_element()
}

/// 终端页右侧精简 Spec 速览抽屉（与主「看板」4 步流程及派发语义对齐）
fn render_spec_quick_drawer(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    flow_cfg: &WorkspaceFlowConfig,
    tasks: &[FlowTask],
    events: &[arbiter_swarm::TimelineEvent],
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> impl IntoElement {
    let tokens = ui_tokens::UiTokens::from_theme(theme);
    let spec_root = flow_cfg.spec_root.as_deref().or_else(|| {
        app.openspec_snapshot
            .as_ref()
            .and_then(|s| s.spec_root.as_deref())
    });
    let (title, title_tooltip) = match (&flow_cfg.mode, &flow_cfg.active_change) {
        (FlowMode::Scratch, _) => ("临时任务 (Scratch)".to_string(), None),
        (_, Some(chg)) => {
            let display = app.resolve_change_display_title(spec_root, chg);
            let tip = if display != *chg {
                Some(format!("{display}\n变更标识: {chg}"))
            } else {
                Some(chg.clone())
            };
            (display, tip)
        }
        _ => ("Spec 速览".to_string(), None),
    };

    let planner_lbl = flow_cfg
        .role_bindings
        .planner
        .as_deref()
        .map(|a| format!("@{a}"))
        .unwrap_or_else(|| "自动".to_string());
    let impl_lbl = if flow_cfg.role_bindings.implementers.is_empty() {
        "自动".to_string()
    } else {
        flow_cfg
            .role_bindings
            .implementers
            .iter()
            .map(|a| format!("@{a}"))
            .collect::<Vec<_>>()
            .join(",")
    };
    let rev_lbl = flow_cfg
        .role_bindings
        .reviewer
        .as_deref()
        .map(|a| format!("@{a}"))
        .unwrap_or_else(|| "自审".to_string());

    let dispatch_session_lbl = match app.board_dispatch_session_for(ws_id) {
        BoardSessionChoice::FollowRole => "跟随角色".to_string(),
        BoardSessionChoice::Existing(name) => format!("@{name}"),
        BoardSessionChoice::NewSession(_) => "新建会话".to_string(),
    };

    let mut body = v_flex()
        .id("spec-quick-drawer-scroll")
        .flex_1()
        .overflow_y_scroll()
        .p_2p5()
        .gap_2();

    // 0. 同步 4 步状态导航指示（① 需求 / ② 方案 / ③ 任务 / ④ 交付，任意步骤自由切换）
    let overlay = app.hub.flow_get_overlay(ws_id);
    let proposal_design_drifted = arbiter_swarm::is_proposal_design_drifted(&overlay);
    let design_sync_in_progress = overlay.design_sync_in_progress;
    let has_existing_plan = flow_cfg.mode != FlowMode::Scratch
        && flow_cfg.active_change.is_some()
        && app
            .openspec_snapshot
            .as_ref()
            .is_some_and(|s| s.artifacts.iter().any(|a| a.id != "proposal" && a.exists));
    let external_drifted = app.external_proposal_drift.as_ref().is_some_and(|d| {
        d.local_drifted
            || !d.diff_unified.trim().is_empty()
            || d.remote_probe.as_ref().is_some_and(|r| {
                r.behind_count > 0
                    || r.default_branch_behind_count > 0
                    || !r.default_branch_proposal_diff.trim().is_empty()
            })
    });
    let done_cnt = tasks
        .iter()
        .filter(|t| t.status == SwarmTaskStatus::Done)
        .count();
    let validate_rep = app.active_validate_report();
    let has_active_change =
        flow_cfg.mode != FlowMode::Scratch && flow_cfg.active_change.is_some();
    let requirement_done = has_active_change
        && app.openspec_snapshot.as_ref().is_some_and(|s| {
            s.artifacts
                .iter()
                .any(|a| a.id == "proposal" && a.status == OpenSpecArtifactStatus::Done)
        });
    let design_done = has_active_change
        && !proposal_design_drifted
        && !external_drifted
        && app
            .openspec_snapshot
            .as_ref()
            .is_some_and(|s| s.is_planning_complete)
        && validate_rep.is_some_and(|r| r.ok && !r.stale);
    let tasks_done = !tasks.is_empty() && done_cnt == tasks.len();
    let steps = [
        (
            "qd-step-req",
            BoardSubView::Requirement,
            "① 需求",
            requirement_done,
            "切换至看板「① 需求」",
        ),
        (
            "qd-step-design",
            BoardSubView::Design,
            "② 方案",
            design_done,
            "切换至看板「② 方案」",
        ),
        (
            "qd-step-tasks",
            BoardSubView::Tasks,
            "③ 任务",
            tasks_done,
            "切换至看板「③ 任务」",
        ),
        (
            "qd-step-ship",
            BoardSubView::Ship,
            "④ 交付",
            false,
            "切换至看板「④ 交付」",
        ),
    ];
    let mut nav_row = h_flex().gap_1().items_center();
    for (id, sub, label, completed, tip) in steps {
        let active = app.board_sub_view == sub;
        let btn = Button::new(id)
            .with_size(Size::XSmall)
            .label(label)
            .tooltip(tip);
        let btn = if active { btn.secondary() } else { btn.ghost() };
        let btn = if completed {
            btn.icon(LucideIcon::Check)
        } else {
            btn
        };
        nav_row = nav_row.child(div().flex_1().min_w(px(0.)).child(btn.w_full().on_click(
            cx.listener(move |this, _, _, cx| {
                this.board_sub_view = sub;
                this.switch_main_tab(MainTab::Board, false, cx);
                cx.notify();
            }),
        )));
    }
    body = body.child(nav_row);

    // 0.5 需求-方案版本漂移、外部规范仓漂移或增量同步中警示卡片
    if has_active_change && (proposal_design_drifted || external_drifted || design_sync_in_progress) {
        let drift_tone = if design_sync_in_progress {
            tokens.info
        } else {
            tokens.warning
        };
        let drift_icon = if design_sync_in_progress {
            LucideIcon::Sparkles
        } else {
            LucideIcon::TriangleAlert
        };
        let drift_label = if design_sync_in_progress {
            if proposal_design_drifted && overlay.design_synced_version > 0 {
                format!(
                    "方案增量同步中 (v{}→v{}) · 待闭合",
                    overlay.design_synced_version, overlay.proposal_version
                )
            } else {
                "方案增量同步中 · 待闭合".to_string()
            }
        } else if proposal_design_drifted && overlay.design_synced_version > 0 {
            format!(
                "需求已变更 (v{}→v{}) · 方案待同步",
                overlay.design_synced_version, overlay.proposal_version
            )
        } else if external_drifted && !proposal_design_drifted {
            "外部需求已变更 · 方案待同步".to_string()
        } else {
            "需求已变更 · 方案待同步".to_string()
        };
        body = body.child(
            v_flex()
                .id("qd-proposal-drift-badge")
                .px_2()
                .py_1p5()
                .gap_1p5()
                .rounded_md()
                .border_1()
                .border_color(drift_tone.border)
                .bg(drift_tone.bg)
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(Icon::new(drift_icon).size(px(12.)).text_color(drift_tone.fg))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(drift_tone.fg)
                                .child(drift_label),
                        ),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .flex_wrap()
                        .child(
                            Button::new("qd-drift-recompute")
                                .primary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Sparkles)
                                .label("增量更新方案与任务")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.trigger_incremental_design_recompute(window, cx);
                                })),
                        )
                        .child(
                            Button::new("qd-drift-goto-design")
                                .secondary()
                                .with_size(Size::XSmall)
                                .label("前往 ② 方案增量同步")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.board_sub_view = BoardSubView::Design;
                                    this.switch_main_tab(MainTab::Board, false, cx);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("qd-drift-view-diff")
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("查看变更 Diff")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_external_drift_diff_modal = true;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("qd-drift-mark-synced")
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("标记方案已同步")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_mark_design_synced(cx);
                                })),
                        ),
                )
                .when(app.has_active_parallel_dev(ws_id), |el| {
                    el.child(
                        div()
                            .text_xs()
                            .text_color(tokens.warning.fg)
                            .child("并行开发正在进行：增量更新将仅追加新任务以保护已勾选进度，请注意协同。"),
                    )
                }),
        );
    } else if has_existing_plan {
        body = body.child(
            v_flex()
                .px_2()
                .py_1p5()
                .gap_1()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(ui_tokens::card_surface_bg(theme))
                .child(
                    h_flex()
                        .gap_1p5()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("规划工件已就绪"),
                        )
                        .child(
                            Button::new("qd-plan-incremental-recompute")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Sparkles)
                                .label("增量更新方案与任务")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.trigger_incremental_design_recompute(window, cx);
                                })),
                        ),
                )
                .when(app.has_active_parallel_dev(ws_id), |el| {
                    el.child(
                        div()
                            .text_xs()
                            .text_color(tokens.warning.fg)
                            .child("并行开发正在进行：增量更新将仅追加新任务以保护已勾选进度，请注意协同。"),
                    )
                }),
        );
    }

    // 1. 紧凑分工与 FollowRole 派发语义条
    body = body.child(
        h_flex()
            .px_2()
            .py_1p5()
            .rounded_md()
            .bg(ui_tokens::card_surface_bg(theme))
            .border_1()
            .border_color(theme.border)
            .justify_between()
            .items_center()
            .gap_1()
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .gap_0p5()
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "规划:{planner_lbl} · 实现:{impl_lbl} · 审查:{rev_lbl}"
                            )),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("派发会话: {dispatch_session_lbl}")),
                    ),
            )
            .child(
                Button::new("quick-drawer-cfg-roles")
                    .ghost()
                    .with_size(Size::XSmall)
                    .label("调整")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.board_sub_view = BoardSubView::Tasks;
                        this.switch_main_tab(MainTab::Board, false, cx);
                        cx.notify();
                    })),
            ),
    );

    // 2. 规范校验状态徽章与轻量阶段派发指示（仅在绑定 Change 时）
    if flow_cfg.mode != FlowMode::Scratch && flow_cfg.active_change.is_some() {
        let is_validating = app.busy_validate_ws.contains(&ws_id);
        let (val_icon, val_label, val_tone, val_action_lbl) = if is_validating {
            (LucideIcon::RefreshCw, "正在校验规范…", tokens.info, "校验中")
        } else if let Some(rep) = validate_rep {
            if rep.stale {
                (
                    LucideIcon::TriangleAlert,
                    "规范已变更·需重检",
                    tokens.warning,
                    "重检",
                )
            } else if rep.ok {
                (LucideIcon::CircleCheck, "规范校验通过", tokens.success, "重检")
            } else {
                (LucideIcon::CircleAlert, "规范校验未通过", tokens.danger, "重检")
            }
        } else {
            (
                LucideIcon::CircleAlert,
                "规范未校验",
                ui_tokens::SemanticTone {
                    fg: theme.muted_foreground,
                    bg: theme.background,
                    border: theme.border,
                },
                "校验",
            )
        };

        body = body.child(
            h_flex()
                .px_2()
                .py_1p5()
                .gap_1p5()
                .rounded_md()
                .border_1()
                .border_color(val_tone.border)
                .bg(val_tone.bg)
                .justify_between()
                .items_center()
                .child(
                    h_flex()
                        .id("qd-validate-jump-design")
                        .flex_1()
                        .min_w(px(0.))
                        .gap_1()
                        .items_center()
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.board_sub_view = BoardSubView::Design;
                            this.switch_main_tab(MainTab::Board, false, cx);
                            cx.notify();
                        }))
                        .child(Icon::new(val_icon).size(px(12.)).text_color(val_tone.fg))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(val_tone.fg)
                                .child(val_label),
                        ),
                )
                .child(
                    Button::new("qd-validate-trigger")
                        .secondary()
                        .with_size(Size::XSmall)
                        .disabled(is_validating)
                        .label(val_action_lbl)
                        .tooltip("触发 OpenSpec 多仓校验（点击左侧状态可跳转「② 方案」查看报告）")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.validate_openspec_action(cx);
                        })),
                ),
        );

        let phase_label = |phase: &str| -> &'static str {
            match phase {
                "proposal" => "需求提案",
                "design" => "技术方案",
                "specs" => "协议规范",
                "tasks" => "任务清单",
                "test-plan" => "自测计划",
                "overall-design" => "全局方案",
                "critic" => "方案挑刺",
                "plan_bundle" => "全套规范生成中",
                "incremental_recompute" => "增量更新方案中",
                "amend_explore" => "只读影响探索中",
                "apply" => "并行开发中",
                _ => "AI 处理中",
            }
        };

        if let Some(disp) = app.active_board_dispatch_state()
            && let Some(phase) = disp.active_phase.as_deref()
        {
            let phase_lbl = phase_label(phase);
            let agent_suffix = disp
                .target_agent
                .as_deref()
                .map(|a| format!(" → @{a}"))
                .unwrap_or_default();
            body = body.child(
                h_flex()
                    .px_2()
                    .py_1()
                    .gap_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(tokens.info.border)
                    .bg(tokens.info.bg)
                    .items_center()
                    .child(
                        Icon::new(LucideIcon::Sparkles)
                            .size(px(12.))
                            .text_color(tokens.info.fg),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_xs()
                            .text_color(tokens.info.fg)
                            .child(format!("正在派发「{phase_lbl}」{agent_suffix}")),
                    ),
            );
        }

        if let Some(apply_disp) = app.active_board_apply_dispatch_state()
            && let Some(phase) = apply_disp.active_phase.as_deref()
        {
            let phase_lbl = phase_label(phase);
            let agent_suffix = apply_disp
                .target_agent
                .as_deref()
                .map(|a| format!(" → @{a}"))
                .unwrap_or_default();
            body = body.child(
                h_flex()
                    .px_2()
                    .py_1()
                    .gap_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(tokens.purple.border)
                    .bg(tokens.purple.bg)
                    .items_center()
                    .child(
                        Icon::new(LucideIcon::Zap)
                            .size(px(12.))
                            .text_color(tokens.purple.fg),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_xs()
                            .text_color(tokens.purple.fg)
                            .child(format!("正在派发「{phase_lbl}」{agent_suffix}")),
                    ),
            );
        }

        // 3. 阶段门禁速览卡
        if let Some(snap) = &app.openspec_snapshot {
            if let Some(next_art) = snap
                .artifacts
                .iter()
                .find(|a| !a.skipped && a.status != OpenSpecArtifactStatus::Done)
            {
                let art_id = next_art.id.clone();
                let short = next_art
                    .label
                    .split(' ')
                    .next()
                    .unwrap_or(&next_art.label)
                    .to_string();
                body = body.child(
                    h_flex()
                        .p_2()
                        .gap_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .bg(ui_tokens::card_surface_bg(theme))
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_xs()
                                .text_color(theme.foreground)
                                .child(format!("下一步：生成「{short}」")),
                        )
                        .child(
                            Button::new("quick-drawer-gen-art")
                                .primary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Sparkles)
                                .label(format!("AI 生成{short}"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.dispatch_openspec_phase_to_ai(art_id.clone(), window, cx);
                                })),
                        ),
                );
            } else if let Some(next_k) = unblocked_next_todo(tasks, None) {
                body = body.child(
                    h_flex()
                        .p_2()
                        .gap_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .bg(ui_tokens::card_surface_bg(theme))
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_xs()
                                .text_color(theme.foreground)
                                .child(format!("下一就绪任务 #{next_k}")),
                        )
                        .child(
                            Button::new("quick-drawer-dispatch-next")
                                .primary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Play)
                                .label("派发")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.board_dispatch_task(next_k.clone(), None, window, cx);
                                })),
                        ),
                );
            }
        }
    }

    // 4. 未完成任务精简列表
    let open_tasks: Vec<&FlowTask> = tasks
        .iter()
        .filter(|t| t.status != SwarmTaskStatus::Done)
        .collect();
    let mut tasks_box = v_flex()
        .p_2()
        .gap_1p5()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(ui_tokens::card_surface_bg(theme))
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(format!("进行与待办 ({done_cnt}/{})", tasks.len())),
                )
                .child(
                    Button::new("quick-drawer-open-tasks")
                        .ghost()
                        .with_size(Size::XSmall)
                        .label("全部 / 新建 →")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.board_sub_view = BoardSubView::Tasks;
                            this.switch_main_tab(MainTab::Board, false, cx);
                            cx.notify();
                        })),
                ),
        );

    if open_tasks.is_empty() {
        tasks_box = tasks_box.child(
            div()
                .py_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("暂无未完成任务"),
        );
    } else {
        for t in open_tasks.into_iter().take(16) {
            let key = t.key.clone();
            let key_act = key.clone();
            let key_done = key.clone();
            let key_rej = key.clone();
            let key_confirm_rej = key.clone();
            let key_confirm_done = key.clone();
            let key_open = key.clone();
            let blocked = t.status == SwarmTaskStatus::Todo && is_task_blocked(t, tasks);
            let show_stop_hint = t.status == SwarmTaskStatus::Doing && t.stop_hook_hint;
            let show_inline_reject = t.status == SwarmTaskStatus::Review
                && app.board_selected_task_key.as_deref() == Some(key.as_str());
            let manual_confirm_reasons = app
                .confirming_manual_complete_task
                .as_ref()
                .filter(|(k, _)| k == &key)
                .map(|(_, reasons)| reasons);

            let st_color = match t.status {
                SwarmTaskStatus::Todo => theme.muted_foreground,
                SwarmTaskStatus::Doing => ui_tokens::semantic_info(theme),
                SwarmTaskStatus::Review => ui_tokens::semantic_warning(theme),
                SwarmTaskStatus::Done => ui_tokens::semantic_success(theme),
            };
            let manual_done_btn = Button::new(SharedString::from(format!("qd-done-{key}")))
                .ghost()
                .with_size(Size::XSmall)
                .label("标记完成")
                .tooltip("人工标记为已完成")
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.request_manual_complete_task(key_done.clone(), cx);
                }));
            let actions: AnyElement = match t.status {
                SwarmTaskStatus::Todo => {
                    let btn = Button::new(SharedString::from(format!("qd-go-{key}")))
                        .secondary()
                        .with_size(Size::XSmall)
                        .disabled(blocked)
                        .label(if blocked { "被阻塞" } else { "派发" });
                    let btn = if blocked {
                        btn.tooltip(format!(
                            "被前置依赖阻塞（{}），请先完成前置任务",
                            t.depends_on.join(", ")
                        ))
                    } else {
                        btn
                    };
                    h_flex()
                        .gap_1()
                        .items_center()
                        .flex_shrink_0()
                        .child(btn.on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            if !blocked {
                                this.board_dispatch_task(key_act.clone(), None, window, cx);
                            }
                        })))
                        .child(manual_done_btn)
                        .into_any_element()
                }
                SwarmTaskStatus::Doing => {
                    let btn = Button::new(SharedString::from(format!("qd-sub-{key}")))
                        .with_size(Size::XSmall)
                        .label("提交审查");
                    let btn = if show_stop_hint {
                        btn.primary()
                    } else {
                        btn.secondary()
                    };
                    h_flex()
                        .gap_1()
                        .items_center()
                        .flex_shrink_0()
                        .child(btn.on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.board_submit_task(key_act.clone(), cx);
                        })))
                        .child(manual_done_btn)
                        .into_any_element()
                }
                SwarmTaskStatus::Review => h_flex()
                    .gap_1()
                    .items_center()
                    .flex_shrink_0()
                    .child(
                        Button::new(SharedString::from(format!("qd-ok-{key}")))
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Check)
                            .label("通过")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.board_approve_task(key_act.clone(), cx);
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("qd-rej-{key}")))
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Undo2)
                            .label("打回")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                if this.board_selected_task_key.as_deref()
                                    == Some(key_rej.as_str())
                                {
                                    this.board_selected_task_key = None;
                                } else {
                                    this.board_selected_task_key = Some(key_rej.clone());
                                    this.board_reject_input
                                        .update(cx, |i, cx| i.focus(window, cx));
                                }
                                cx.notify();
                            })),
                    )
                    .child(manual_done_btn)
                    .into_any_element(),
                SwarmTaskStatus::Done => div().into_any_element(),
            };

            let mut item_card = v_flex()
                .rounded_sm()
                .overflow_hidden()
                .bg(theme.background)
                .border_1()
                .border_color(if t.stale {
                    tokens.danger.border
                } else if show_stop_hint || manual_confirm_reasons.is_some() {
                    tokens.warning.border
                } else {
                    theme.border
                })
                .child(
                    h_flex()
                        .id(SharedString::from(format!("qd-row-{key}")))
                        .p_1p5()
                        .gap_1p5()
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.board_selected_task_key = Some(key_open.clone());
                            this.board_sub_view = BoardSubView::Tasks;
                            this.switch_main_tab(MainTab::Board, false, cx);
                            cx.notify();
                        }))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w(px(0.))
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .flex_wrap()
                                        .gap_1()
                                        .items_center()
                                        .child(
                                            div()
                                                .px_1()
                                                .rounded_sm()
                                                .bg(st_color.opacity(0.16))
                                                .text_xs()
                                                .text_color(st_color)
                                                .child(format!("#{key} {}", t.status.label())),
                                        )
                                        .when(t.stale, |el| {
                                            el.child(
                                                div()
                                                    .px_1()
                                                    .rounded_sm()
                                                    .border_1()
                                                    .border_color(tokens.danger.border)
                                                    .bg(tokens.danger.bg)
                                                    .text_xs()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(tokens.danger.fg)
                                                    .child("stale · 需求已变"),
                                            )
                                        })
                                        .when(blocked, |el| {
                                            el.child(
                                                div()
                                                    .px_1()
                                                    .rounded_sm()
                                                    .bg(tokens.warning.bg)
                                                    .text_xs()
                                                    .text_color(tokens.warning.fg)
                                                    .child(format!(
                                                        "被阻塞({})",
                                                        t.depends_on.join(",")
                                                    )),
                                            )
                                        })
                                        .when(show_stop_hint, |el| {
                                            el.child(
                                                div()
                                                    .px_1()
                                                    .rounded_sm()
                                                    .bg(tokens.warning.bg)
                                                    .text_xs()
                                                    .text_color(tokens.warning.fg)
                                                    .child("已停止输出"),
                                            )
                                        })
                                        .when_some(t.assignee.as_deref(), |el, a| {
                                            el.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(format!("@{a}")),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(theme.foreground)
                                        .child(t.title.clone()),
                                ),
                        )
                        .child(actions),
                );

            if show_inline_reject {
                item_card = item_card.child(
                    v_flex()
                        .px_1p5()
                        .pb_1p5()
                        .pt_1()
                        .gap_1()
                        .border_t_1()
                        .border_color(theme.border)
                        .child(Input::new(&app.board_reject_input).small())
                        .child(
                            h_flex()
                                .justify_end()
                                .gap_1()
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "qd-rej-cancel-{key}"
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .label("取消")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.board_selected_task_key = None;
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "qd-rej-submit-{key}"
                                    )))
                                    .primary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Undo2)
                                    .label("确认打回")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.board_reject_task_from_ui(
                                            key_confirm_rej.clone(),
                                            window,
                                            cx,
                                        );
                                    })),
                                ),
                        ),
                );
            }

            if let Some(reasons) = manual_confirm_reasons {
                let mut reason_list = v_flex().gap_0p5();
                for reason in reasons {
                    reason_list = reason_list.child(
                        div()
                            .text_xs()
                            .text_color(tokens.warning.fg)
                            .child(format!("• {reason}")),
                    );
                }
                item_card = item_card.child(
                    v_flex()
                        .id(SharedString::from(format!("qd-manual-confirm-{key}")))
                        .px_1p5()
                        .py_1p5()
                        .gap_1()
                        .border_t_1()
                        .border_color(tokens.warning.border)
                        .bg(tokens.warning.bg)
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(
                                    Icon::new(LucideIcon::TriangleAlert)
                                        .size(px(12.))
                                        .text_color(tokens.warning.fg),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(tokens.warning.fg)
                                        .child("存在风险，确认仍标记完成？"),
                                ),
                        )
                        .child(reason_list)
                        .child(
                            h_flex()
                                .justify_end()
                                .gap_1()
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "qd-manual-cancel-{key}"
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .label("取消")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.cancel_manual_complete_task(cx);
                                    })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "qd-manual-ok-{key}"
                                    )))
                                    .primary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Check)
                                    .label("确认完成")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.board_manual_complete_task(
                                            key_confirm_done.clone(),
                                            cx,
                                        );
                                    })),
                                ),
                        ),
                );
            }

            tasks_box = tasks_box.child(item_card);
        }
    }
    body = body.child(tasks_box);

    // 4. 底部折叠式协同动态
    let mut timeline_sec = v_flex()
        .border_t_1()
        .border_color(theme.border)
        .px_2p5()
        .py_1p5()
        .gap_1()
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    h_flex()
                        .id("qd-timeline-toggle")
                        .gap_1()
                        .items_center()
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_swarm_timeline_fold = !this.show_swarm_timeline_fold;
                            cx.notify();
                        }))
                        .child(
                            Icon::new(if app.show_swarm_timeline_fold {
                                LucideIcon::ChevronDown
                            } else {
                                LucideIcon::ChevronRight
                            })
                            .size(px(12.))
                            .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.muted_foreground)
                                .child("协同动态"),
                        ),
                )
                .when(app.show_swarm_timeline_fold && !events.is_empty(), |el| {
                    el.child(
                        Button::new("qd-timeline-clear")
                            .ghost()
                            .with_size(Size::XSmall)
                            .label("清空")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.clear_timeline_action(ws_id, cx);
                            })),
                    )
                }),
        );

    if app.show_swarm_timeline_fold {
        let mut ev_list = v_flex()
            .id("qd-timeline-list")
            .max_h(px(180.))
            .overflow_y_scroll()
            .gap_1();
        if events.is_empty() {
            ev_list = ev_list.child(
                div()
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("暂无协同记录"),
            );
        } else {
            for (orig_idx, ev) in events.iter().enumerate().rev().take(30) {
                let tl_group = SharedString::from(format!("qd-tl-row-{orig_idx}"));
                ev_list = ev_list.child(
                    h_flex()
                        .id(SharedString::from(format!("qd-tl-item-{orig_idx}")))
                        .group(tl_group.clone())
                        .p_1p5()
                        .rounded(px(ui_tokens::RADIUS_MD))
                        .bg(theme.background)
                        .border_1()
                        .border_color(theme.border.opacity(0.55))
                        .justify_between()
                        .items_start()
                        .gap_1p5()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w(px(0.))
                                .gap(px(2.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.primary)
                                        .child(format!("@{} → @{} [{}]", ev.from, ev.to, ev.kind)),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(ev.summary.clone()),
                                ),
                        )
                        .child(
                            div()
                                .opacity(0.0)
                                .group_hover(tl_group, |s| s.opacity(1.0))
                                .child(
                                    Button::new(SharedString::from(format!("qd-tl-del-{orig_idx}")))
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::X)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.delete_timeline_item_action(ws_id, orig_idx, cx);
                                        })),
                                ),
                        ),
                );
            }
        }
        timeline_sec = timeline_sec.child(ev_list);
    }

    v_flex()
        .size_full()
        .overflow_hidden()
        .child(
            h_flex()
                .h(px(36.))
                .px_2p5()
                .gap_1p5()
                .flex_shrink_0()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .id("qd-header-title")
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .when_some(title_tooltip, |el, tip| {
                            el.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        })
                        .child(title),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            Button::new("qd-open-full-board")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::ExternalLink)
                                .label("全宽看板")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.switch_main_tab(MainTab::Board, false, cx);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("qd-close-drawer")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::X)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_timeline = false;
                                    cx.notify();
                                })),
                        ),
                ),
        )
        .child(body)
        .child(timeline_sec)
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
