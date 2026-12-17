#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

mod board;
mod code_view;
mod diff_view;
mod image_cache;
mod merge_resolver_modal;
mod mermaid_plugin;
mod modals;
mod orca_overlays;
mod plugin_view;
mod search_replace;
mod self_check;
mod settings_view;
mod sessions_view;
mod side_chat_drawer;
mod usage_view;
mod state;
mod swarm_view;
mod terminal_view;
mod ui_tokens;
mod updater;
mod workspace_rail;

use std::path::PathBuf;
use std::time::Duration;

use arbiter_workspace::normalize_user_path;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::tooltip::{Tooltip, TooltipDefaults};
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, Size, Theme, ThemeRegistry, TitleBar,
    WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::board::{ChangePickerLocation, render_board_view, render_change_picker};
use crate::code_view::render_code_view;
use crate::modals::render_box_resize_grip;
use crate::plugin_view::render_plugin_panel_view;
use crate::self_check::run_self_check;
use crate::state::{
    ArbiterApp, BoardSubView, CodeSubMode, GlobalSearchTab, GlobalCanvasView, MainTab, SettingsSection,
    TerminalLayout,
};
use crate::swarm_view::{render_swarm_view, select_visible_terminals};
use crate::workspace_rail::{render_collapsed_workspace_rail, render_workspace_rail};

actions!(
    arbiter_menu,
    [
        AboutArbiter,
        CheckForUpdates,
        OpenGeneralSettings,
        OpenCliSettings,
        AddRootProject,
        NewWorkspace,
        ImportFromStandardFlavor,
        OpenSessionsModal,
        NewCodeFile,
        SaveActiveFile,
        SaveAllFiles,
        ToggleAutoSave,
        FindInFile,
        ReplaceInFile,
        GlobalSearch,
        GlobalSearchReplace,
        ToggleSidebar,
        SwitchTabSwarm,
        SwitchTabBoard,
        SwitchTabCode,
        SwitchTabDiff,
        ToggleCodeTerminal,
        GitPullAll,
        GitMergeMaster,
        GitOpenBranchesModal,
        HideApp,
        HideOtherApps,
        ShowAllApps,
        QuitApp,
    ]
);

impl ArbiterApp {
    fn is_terminal_focused(&self, window: &Window, cx: &App) -> bool {
        self.terminal_views
            .values()
            .any(|tv| tv.read(cx).focus_handle.contains_focused(window, cx))
    }
}

impl Render for ArbiterApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.apply_interface_size(window, cx);
        self.flush_pending_image_evictions(cx);
        crate::image_cache::flush_all_pending_image_drops(window, cx);
        let rail_spec_seq = self.hub.spec_change_seq();
        let rail_spec_changed = rail_spec_seq != self.last_seen_rail_spec_seq;
        if rail_spec_changed && !self.rail_spec_scanning {
            self.last_seen_rail_spec_seq = rail_spec_seq;
            self.refresh_rail_spec_overview(cx);
        }
        if (rail_spec_changed
            || self.last_requested_openspec_ws_seq.map(|(ws_id, _)| ws_id)
                != self.active_workspace_id)
            && self
                .active_workspace_id
                .map(|ws_id| (ws_id, self.hub.workspace_spec_seq(ws_id)))
                != self.last_requested_openspec_ws_seq
        {
            self.refresh_openspec_snapshot(cx);
        }
        let cur_repo_seq = self.hub.repo_change_seq();
        if cur_repo_seq != self.last_seen_repo_seq {
            self.last_seen_repo_seq = cur_repo_seq;
            let events = self.hub.take_repo_topology_events();
            self.handle_repo_topology_events(events, cx);
        }
        if self.active_global_view.is_none()
            && let Some(restore_opt) = self.pending_ws_file_restore.take()
        {
            let weak_restore = cx.weak_entity();
            window.defer(cx, move |window, cx| {
                if let Some(ent) = weak_restore.upgrade() {
                    ent.update(cx, |this, cx| match restore_opt {
                        Some(path) => this.activate_open_file_tab(path, window, cx),
                        None => this.clear_active_editor(window, cx),
                    });
                }
            });
        }
        if self.active_global_view.is_none()
            && let Some((focus_ws_id, focus_agent)) = self.pending_ws_terminal_focus.take()
        {
            let term_visible = self.active_tab == MainTab::Swarm
                || (matches!(self.active_tab, MainTab::Code | MainTab::Diff)
                    && self.code_terminal_open);
            if term_visible
                && self.active_workspace_id == Some(focus_ws_id)
                && !self.show_global_search
            {
                let weak_focus = cx.weak_entity();
                window.defer(cx, move |window, cx| {
                    if let Some(ent) = weak_focus.upgrade() {
                        ent.update(cx, |this, cx| {
                            if this.active_global_view.is_none()
                                && this.active_workspace_id == Some(focus_ws_id)
                                && this.active_terminal.as_deref() == Some(focus_agent.as_str())
                            {
                                let fh = this.ensure_terminal_focus_handle(
                                    focus_ws_id,
                                    &focus_agent,
                                    cx,
                                );
                                fh.focus(window, cx);
                            }
                        });
                    }
                });
            }
        }
        let theme = cx.theme().clone();
        let tokens = ui_tokens::UiTokens::from_theme(&theme);
        let panels = self.plugin_host.panels();
        let visible_tab = self.active_global_view.is_none().then_some(&self.active_tab);

        let (ws_proj_part, ws_leaf_part) = match (self.active_project(), self.active_workspace()) {
            (Some(p), Some(w)) => (Some(p.name), w.name),
            (Some(p), None) => (None, p.name),
            _ => (None, "未选择工作区".to_string()),
        };
        let active_ws_tip = match &ws_proj_part {
            Some(p) => format!("{p} / {ws_leaf_part}"),
            None => ws_leaf_part.clone(),
        };
        let header_change_picker = self.active_workspace_id.map(|ws_id| {
            render_change_picker(self, ws_id, ChangePickerLocation::Header, window, cx)
        });

        // 顶部沉浸式融合标题栏
        let header = TitleBar::new()
            .h(px(ui_tokens::TITLE_BAR_H))
            .bg(theme.title_bar)
            .border_color(theme.title_bar_border)
            .child(
                h_flex()
                    .w_full()
                    .h_full()
                    .pr_3()
                    .overflow_hidden()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .gap_2()
                            .items_center()
                            .when(!self.sidebar_collapsed, |el| {
                                el.child(
                                    div()
                                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                            window.prevent_default();
                                            cx.stop_propagation();
                                        })
                                        .child(
                                            Button::new("header-toggle-sidebar")
                                                .ghost()
                                                .with_size(Size::XSmall)
                                                .icon(LucideIcon::PanelLeftClose)
                                                .tooltip("折叠工作区侧边栏 (⌘\\)")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.sidebar_collapsed = true;
                                                    cx.notify();
                                                })),
                                        ),
                                )
                            })
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(h_flex()
                                    .id("header-active-ws-badge")
                                    .max_w(px(380.))
                                    .px_1p5()
                                    .py(px(3.))
                                    .gap_1p5()
                                    .items_center()
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.accent.opacity(0.65)))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(active_ws_tip.clone()).build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if this.sidebar_collapsed {
                                            this.sidebar_collapsed = false;
                                            cx.notify();
                                        }
                                    }))
                                    .child(
                                        Icon::new(LucideIcon::Folder)
                                            .size(px(13.))
                                            .text_color(tokens.text_secondary),
                                    )
                                    .when_some(ws_proj_part, |el, proj_name| {
                                        el.child(
                                            div()
                                                .max_w(px(130.))
                                                .truncate()
                                                .whitespace_nowrap()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(proj_name),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground.opacity(0.45))
                                                .child("/"),
                                        )
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(tokens.text_secondary)
                                            .truncate()
                                            .child(ws_leaf_part),
                                    ))
                                    .when_some(header_change_picker, |el, picker| el.child(picker)),
                            ),
                    )
                    .child({
                        let has_pending_review = self.active_workspace_id.is_some_and(|ws_id| {
                            self.active_flow_tasks(ws_id)
                                .iter()
                                .any(|t| t.status == arbiter_swarm::SwarmTaskStatus::Review)
                        });
                        let mut board_tab = tab_btn_owned(
                            "tab-board".to_string(),
                            "看板".to_string(),
                            Some(LucideIcon::Kanban),
                            MainTab::Board,
                            visible_tab,
                            &theme,
                            cx,
                        );
                        if has_pending_review {
                            board_tab = board_tab.child(
                                div()
                                    .w(px(6.))
                                    .h(px(6.))
                                    .rounded_full()
                                    .bg(ui_tokens::semantic_warning(&theme)),
                            );
                        }
                        let mut tab_bar = ui_tokens::segmented_bar(&theme)
                            .child(tab_btn(
                                "终端",
                                Some(LucideIcon::SquareTerminal),
                                MainTab::Swarm,
                                visible_tab,
                                &theme,
                                cx,
                            ))
                            .child(board_tab)
                            .child(tab_btn(
                                "文件",
                                Some(LucideIcon::FolderOpen),
                                MainTab::Code,
                                visible_tab,
                                &theme,
                                cx,
                            ));

                        for p in panels {
                            let pid = p.panel_id.clone();
                            let title = p.title.clone();
                            tab_bar = tab_bar.child(tab_btn_owned(
                                pid.clone(),
                                title,
                                Some(LucideIcon::Sparkles),
                                MainTab::Plugin(pid),
                                visible_tab,
                                &theme,
                                cx,
                            ));
                        }
                        tab_bar
                    })
                    .child({
                        let mut right_actions = h_flex().flex_shrink_0().gap_1p5().items_center();
                        if arbiter_workspace::is_test_flavor() {
                            let test_badge_label = match crate::updater::current_test_slug() {
                                Some(slug) => format!("测试版 · {slug}"),
                                None => "测试版".to_string(),
                            };
                            right_actions = right_actions.child(
                                h_flex()
                                    .id("header-test-flavor-badge")
                                    .flex_shrink_0()
                                    .h(px(22.))
                                    .px_2()
                                    .gap_1()
                                    .items_center()
                                    .rounded_full()
                                    .bg(tokens.warning.bg)
                                    .border_1()
                                    .border_color(tokens.warning.border)
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.85))
                                    .tooltip(|window, cx| {
                                        Tooltip::new("当前运行独立测试版，点击查看版本与发布通道")
                                            .build(window, cx)
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                                        window.prevent_default();
                                    })
                                     .on_click(cx.listener(|this, _, window, cx| {
                                         this.open_update_settings(false, window, cx);
                                    }))
                                    .child(
                                        Icon::new(LucideIcon::Sparkles)
                                            .size(px(11.))
                                            .text_color(tokens.warning.fg),
                                    )
                                    .child(
                                        div()
                                            .max_w(px(180.))
                                            .truncate()
                                            .whitespace_nowrap()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(tokens.warning.fg)
                                            .child(test_badge_label),
                                    ),
                            );
                        }
                        if self.updater_installed_app.is_some() {
                            let (upd_icon, upd_label, upd_tip) = if self.updater_installed_replaced {
                                (
                                    LucideIcon::RefreshCw,
                                    "重启更新",
                                    "新版本已安装，点击打开立即重启",
                                )
                            } else {
                                (
                                    LucideIcon::FolderOpen,
                                    "更新已下载",
                                    "安装包已在后台下载完成，点击查看详情",
                                )
                            };
                            right_actions = right_actions.child(
                                Button::new("header-check-update")
                                    .primary()
                                    .with_size(Size::XSmall)
                                    .icon(upd_icon)
                                    .label(upd_label)
                                    .tooltip(upd_tip)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_update_settings(false, window, cx);
                                    })),
                            );
                        } else if let Some(prog) = &self.updater_download_progress {
                            let pct = if prog.total_bytes > 0 {
                                ((prog.downloaded_bytes as f64 / prog.total_bytes as f64) * 100.0)
                                    .clamp(0.0, 100.0)
                                    .round() as u32
                            } else {
                                0
                            };
                            let lbl = if prog.total_bytes > 0 {
                                format!("下载中 {pct}%")
                            } else {
                                "正在更新...".to_string()
                            };
                            right_actions = right_actions.child(
                                Button::new("header-check-update")
                                    .secondary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Download)
                                    .label(lbl)
                                    .tooltip("点击查看下载进度与实时网速")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_update_settings(false, window, cx);
                                    })),
                            );
                        } else if let Some(Ok(rel)) = &self.updater_result
                            && rel.has_update
                            && rel.blocked_reason.is_none()
                            && self.updater_config.dismissed_tag.as_deref()
                                != Some(rel.latest_tag.as_str())
                            && self.updater_session_dismissed_tag.as_deref()
                                != Some(rel.latest_tag.as_str())
                        {
                            right_actions = right_actions.child(
                                Button::new("header-check-update")
                                    .primary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Download)
                                    .label(format!("新版本 {}", rel.latest_tag))
                                    .tooltip("查看发布说明并升级")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_update_settings(false, window, cx);
                                    })),
                            );
                        }
                        right_actions
                            .child(orca_overlays::render_header(self, cx))
                            .child(
                                h_flex()
                                    .id("header-global-search")
                                    .flex_shrink_0()
                                    .h(px(26.))
                                    .px_2p5()
                                    .gap_2()
                                    .items_center()
                                    .rounded(px(7.))
                                    .bg(theme.secondary.opacity(0.85))
                                    .border_1()
                                    .border_color(theme.border)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.accent))
                                    .tooltip(|window, cx| {
                                        Tooltip::new("全局搜索 (⌘P)").build(window, cx)
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                                        window.prevent_default();
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.copy_path_picker = None;
                                        this.show_global_search = !this.show_global_search;
                                        if this.show_global_search {
                                            this.global_search_tab = GlobalSearchTab::FilesAndSymbols;
                                            this.run_global_search(cx);
                                            this.search_input
                                                .update(cx, |i, cx| i.focus(window, cx));
                                        }
                                        cx.notify();
                                    }))
                                    .child(
                                        Icon::new(LucideIcon::Search)
                                            .size(px(12.))
                                            .text_color(theme.muted_foreground),
                                    )
                                    .child(ui_tokens::kbd_badge("⌘P", &theme)),
                            )
                    }),
            );

        // 折叠时只构建图标栏。
        let rail = if self.sidebar_collapsed {
            render_collapsed_workspace_rail(self, cx).into_any_element()
        } else {
            render_workspace_rail(self, window, cx).into_any_element()
        };
        let (main_pane, visible_terminals) = if let Some(view) = self.active_global_view.clone() {
            (settings_view::render_global_canvas(self, view, window, cx), Vec::new())
        } else {
            match self.active_tab.clone() {
                MainTab::Swarm => render_swarm_view(self, window, cx),
                MainTab::Board => (render_board_view(self, window, cx).into_any_element(), Vec::new()),
                MainTab::Code | MainTab::Diff => {
                    let pane = render_code_view(self, window, cx).into_any_element();
                    let visible = if let Some(ws_id) = self.active_workspace_id
                        && self.code_terminal_open
                    {
                        select_visible_terminals(
                            &self.hub.workspace_terminals(ws_id),
                            self.active_terminal.as_deref(),
                            TerminalLayout::Single,
                            None,
                        )
                    } else {
                        Vec::new()
                    };
                    (pane, visible)
                }
                MainTab::Plugin(panel_id) => (
                    render_plugin_panel_view(self, &panel_id, window, cx).into_any_element(),
                    Vec::new(),
                ),
            }
        };
        for ((ws_id, name), view) in &self.terminal_views {
            let visible = Some(*ws_id) == self.active_workspace_id
                && visible_terminals.iter().any(|term| term.agent_name == *name);
            if !visible && view.read(cx).has_cached_lines() {
                view.update(cx, |terminal, _| terminal.clear_line_cache());
            }
        }

        let mut shell = v_flex()
            .track_focus(&self.global_canvas_focus)
            .image_cache(self.image_cache.clone())
            .relative()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                crate::mermaid_plugin::handle_inline_mermaid_mouse_move(ev, window);
                this.update_box_resize(ev.position, window, cx);
                let selecting_views: Vec<_> = this
                    .terminal_views
                    .values()
                    .filter(|tv| {
                        tv.read(cx).is_selecting() || tv.read(cx).is_dragging_scrollbar()
                    })
                    .cloned()
                    .collect();
                for tv in selecting_views {
                    if ev.dragging() {
                        tv.update(cx, |v, cx| v.handle_window_mouse_move(ev.position, cx));
                    } else {
                        tv.update(cx, |v, cx| v.handle_window_mouse_up(cx));
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    crate::mermaid_plugin::end_inline_mermaid_drag(window);
                    this.end_box_resize();
                    let selecting_views: Vec<_> = this
                        .terminal_views
                        .values()
                        .filter(|tv| {
                            tv.read(cx).is_selecting() || tv.read(cx).is_dragging_scrollbar()
                        })
                        .cloned()
                        .collect();
                    for tv in selecting_views {
                        tv.update(cx, |v, cx| v.handle_window_mouse_up(cx));
                    }
                }),
            )
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if !this.show_global_search
                    && !window.has_focused_input(cx)
                    && !this.is_terminal_focused(window, cx)
                    && let Some(opt_len) = this.copy_path_picker.as_ref().map(|p| p.options.len())
                {
                    let ks = &event.keystroke;
                    let no_mod =
                        !ks.modifiers.platform && !ks.modifiers.control && !ks.modifiers.alt;
                    if ks.key == "escape" {
                        this.close_copy_path_picker(cx);
                        cx.stop_propagation();
                        return;
                    } else if no_mod && ks.key == "up" {
                        this.move_copy_path_picker_selection(-1, cx);
                        cx.stop_propagation();
                        return;
                    } else if no_mod && ks.key == "down" {
                        this.move_copy_path_picker_selection(1, cx);
                        cx.stop_propagation();
                        return;
                    } else if no_mod && ks.key == "enter" {
                        this.confirm_copy_path_picker_selected(cx);
                        cx.stop_propagation();
                        return;
                    } else if no_mod && matches!(ks.key.as_str(), "1" | "2" | "3" | "4") {
                        let idx = (ks.key.as_bytes()[0] - b'1') as usize;
                        if idx < opt_len {
                            this.confirm_copy_path_picker_index(idx, cx);
                        }
                        cx.stop_propagation();
                        return;
                    }
                }
                if crate::modals::modal_primary_shortcut(event)
                    && this.submit_board_modal_primary(window, cx)
                {
                    cx.stop_propagation();
                    return;
                }
                if event.keystroke.key == "escape" {
                    if this.attachment_image_preview.is_some() {
                        this.clear_attachment_image_preview();
                        cx.notify();
                        cx.stop_propagation();
                    } else if this.mermaid_lightbox.is_some() {
                        this.close_mermaid_lightbox(cx);
                        cx.notify();
                        cx.stop_propagation();
                    } else if this.pending_rail_close_sessions.take().is_some() {
                        // 在终端子视图处理前消费 Esc，避免透传 PTY。
                        cx.notify();
                        cx.stop_propagation();
                    }
                } else if this.pending_rail_close_sessions.is_some()
                    && this.is_terminal_focused(window, cx)
                {
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let ks = &event.keystroke;
                let workspace_canvas = this.active_global_view.is_none();
                #[cfg(target_os = "macos")]
                let primary_mod =
                    ks.modifiers.platform && !ks.modifiers.control && !ks.modifiers.alt;
                #[cfg(not(target_os = "macos"))]
                let primary_mod = ks.modifiers.control && !ks.modifiers.alt;

                if this.show_global_search
                    && this.global_search_tab == GlobalSearchTab::FilesAndSymbols
                {
                    if ks.key == "down" {
                        this.move_global_search_selection(1, cx);
                        cx.stop_propagation();
                        return;
                    } else if ks.key == "up" {
                        this.move_global_search_selection(-1, cx);
                        cx.stop_propagation();
                        return;
                    } else if ks.key == "tab" {
                    } else if ks.key == "enter" {
                        this.confirm_global_search_selection(window, cx);
                        cx.stop_propagation();
                        return;
                    }
                }

                let any_terminal_focused = this.is_terminal_focused(window, cx);
                let is_term_find = (cfg!(target_os = "macos")
                    && primary_mod
                    && !ks.modifiers.shift
                    && ks.key.eq_ignore_ascii_case("f"))
                    || (!cfg!(target_os = "macos")
                        && primary_mod
                        && ks.modifiers.shift
                        && ks.key.eq_ignore_ascii_case("f"));

                if workspace_canvas && primary_mod && ks.key.eq_ignore_ascii_case("s") {
                    if matches!(this.active_tab, MainTab::Code | MainTab::Diff)
                        && this.current_file.is_some()
                    {
                        this.save_current_code_file(cx);
                        cx.stop_propagation();
                    }
                } else if is_term_find
                    && !this.has_blocking_modal_for_terminal_shortcuts()
                    && (any_terminal_focused || matches!(this.active_tab, MainTab::Swarm))
                    && let Some(tv) = this.target_terminal_view_for_shortcut(window, cx)
                {
                    tv.update(cx, |v, cx| v.open_search_bar(window, cx));
                    cx.stop_propagation();
                } else if workspace_canvas
                    && primary_mod
                    && ks.key.eq_ignore_ascii_case("f")
                    && !ks.modifiers.alt
                    && !(cfg!(target_os = "macos") && ks.modifiers.shift)
                    && matches!(this.active_tab, MainTab::Code | MainTab::Diff)
                    && this.current_file.is_some()
                    && !any_terminal_focused
                {
                    this.trigger_editor_find_or_replace(ks.modifiers.shift, window, cx);
                    cx.stop_propagation();
                } else if !this.has_blocking_modal_for_terminal_shortcuts()
                    && primary_mod
                    && !ks.modifiers.alt
                    && (any_terminal_focused
                        || (matches!(this.active_tab, MainTab::Swarm)
                            && this.target_terminal_view_for_shortcut(window, cx).is_some()))
                    && matches!(ks.key.as_str(), "=" | "+" | "-" | "0")
                {
                    match ks.key.as_str() {
                        "=" | "+" => this.adjust_terminal_font_size(1.0, cx),
                        "-" => this.adjust_terminal_font_size(-1.0, cx),
                        "0" => this.reset_terminal_font_size(cx),
                        _ => {}
                    }
                    cx.stop_propagation();
                } else if (cfg!(target_os = "macos")
                    && primary_mod
                    && ks.key.eq_ignore_ascii_case("p"))
                    || (!cfg!(target_os = "macos")
                        && primary_mod
                        && ks.modifiers.shift
                        && ks.key.eq_ignore_ascii_case("p"))
                {
                    this.copy_path_picker = None;
                    this.show_global_search = !this.show_global_search;
                    if this.show_global_search {
                        this.global_search_tab = GlobalSearchTab::FilesAndSymbols;
                        this.run_global_search(cx);
                        this.search_input.update(cx, |i, cx| i.focus(window, cx));
                    }
                    cx.notify();
                    cx.stop_propagation();
                } else if primary_mod
                    && !ks.modifiers.shift
                    && ks.key.eq_ignore_ascii_case("k")
                    && !this.is_terminal_focused(window, cx)
                {
                    this.copy_path_picker = None;
                    this.show_global_search = !this.show_global_search;
                    if this.show_global_search {
                        this.global_search_tab = GlobalSearchTab::FilesAndSymbols;
                        this.run_global_search(cx);
                        this.search_input.update(cx, |i, cx| i.focus(window, cx));
                    }
                    cx.notify();
                    cx.stop_propagation();
                } else if workspace_canvas
                    && !this.has_blocking_modal_for_terminal_shortcuts()
                    && !any_terminal_focused
                    && !window.has_focused_input(cx)
                    && primary_mod
                    && ks.modifiers.shift
                    && ks.key.eq_ignore_ascii_case("c")
                {
                    if this.open_copy_path_picker_from_active_view(window, cx) {
                        cx.stop_propagation();
                    }
                } else if workspace_canvas
                    && primary_mod
                    && !ks.modifiers.shift
                    && ks.key.eq_ignore_ascii_case("d")
                    && this.active_tab == MainTab::Board
                    && !window.has_focused_input(cx)
                {
                    this.toggle_deliver_board_view(cx);
                    cx.stop_propagation();
                } else if workspace_canvas
                    && primary_mod
                    && !ks.modifiers.shift
                    && ks.key.eq_ignore_ascii_case("n")
                {
                    if this.active_tab == MainTab::Code {
                        if cfg!(target_os = "macos") || !this.is_terminal_focused(window, cx) {
                            this.begin_inline_create(None, false, window, cx);
                            cx.stop_propagation();
                        }
                    } else if this.active_tab == MainTab::Board
                        && (cfg!(target_os = "macos")
                            || (!this.is_terminal_focused(window, cx)
                                && !window.has_focused_input(cx)))
                    {
                        if this.active_board_sub_view() == BoardSubView::Bugs {
                            this.open_bug_modal(window, cx);
                        } else {
                            this.open_create_task_modal(window, cx);
                        }
                        cx.notify();
                        cx.stop_propagation();
                    }
                } else if primary_mod && ks.key == "1" {
                    this.switch_main_tab(MainTab::Swarm, false, cx);
                    cx.notify();
                    cx.stop_propagation();
                } else if primary_mod && ks.key == "2" {
                    this.switch_main_tab(MainTab::Board, false, cx);
                    cx.notify();
                    cx.stop_propagation();
                } else if primary_mod && ks.key == "3" {
                    this.switch_main_tab(MainTab::Code, false, cx);
                    cx.notify();
                    cx.stop_propagation();
                } else if primary_mod
                    && ks.key.eq_ignore_ascii_case("b")
                    && !ks.modifiers.alt
                    && !ks.modifiers.shift
                {
                    this.sidebar_collapsed = !this.sidebar_collapsed;
                    cx.notify();
                    cx.stop_propagation();
                } else if ks.key.eq_ignore_ascii_case("l") && ks.modifiers.shift && !ks.modifiers.alt
                    && (if cfg!(target_os = "macos") { ks.modifiers.platform } else { ks.modifiers.control })
                    && workspace_canvas && !this.show_global_search
                    && matches!(this.active_tab, MainTab::Code | MainTab::Diff)
                {
                    if this.code_editor.read(cx).focus_handle(cx).is_focused(window) {
                        this.open_code_side_chat(window, cx);
                        cx.stop_propagation();
                    } else if this.active_tab == MainTab::Diff
                        && let Some((selection, context)) = diff_view::diff_side_chat_text(this)
                    {
                        this.open_side_chat(this.active_side_chat_target(), selection, context, window, cx);
                        cx.stop_propagation();
                    }
                } else if ks.key == "escape"
                    && (!workspace_canvas
                        || this.usage_modal_agent.is_some()
                        || this.attachment_image_preview.is_some()
                        || this.mermaid_lightbox.is_some()
                        || this
                            .merge_resolver
                            .as_ref()
                            .is_some_and(|_| !this.merge_resolver_minimized)
                        || this.force_delete_ws_confirm.is_some()
                        || this.pending_repo_remove_confirm.is_some()
                        || this.show_cli_edit_modal
                        || this.show_unsaved_exit_modal
                        || this.show_busy_exit_modal
                        || !this.pending_rail_delete_sessions.is_empty()
                        || this.rename_target.is_some()
                        || this.show_sessions_modal
                        || this.show_new_workspace
                        || this.show_import_standard_modal
                        || this.pending_specs_modal_project_id.is_some()
                        || this.show_new_req_modal
                        || this.show_create_task_modal
                        || this.pending_delete_fs_target.is_some()
                        || this.show_amend_modal
                        || this.show_external_drift_diff_modal
                        || this.show_full_regenerate_confirm_modal
                        || this.stage_action_menu_open
                        || this.board_stage_routes_popover_open
                        || this.open_change_picker.is_some()
                        || this.show_git_ops_modal
                        || this.show_baseline_restore_confirm
                        || this.batch_merge_summary.is_some()
                        || this.show_global_search
                        || this.orca.overlay.is_some()
                        || this.side_chat.visible
                        || this.inline_create.is_some()
                        || this.file_find_open
                        || this.rail_multiselect_ws.is_some()
                        || this.has_active_ws_terminal_context_menu(cx)
                        || this.has_active_ws_terminal_search_open(cx))
                {
                    if this.show_new_workspace && this.new_ws_creating {
                        // 新建 Worktree 工作区异步创建中：忽略 Esc，禁止关闭弹窗
                    } else if this.usage_modal_agent.is_some() {
                        this.usage_modal_agent = None;
                    } else if this.attachment_image_preview.is_some() {
                        this.clear_attachment_image_preview();
                    } else if this.mermaid_lightbox.is_some() {
                        this.close_mermaid_lightbox(cx);
                    } else if this.orca.overlay.is_some() {
                        this.orca.close_overlay();
                    } else if this.side_chat.visible {
                        this.side_chat.visible = false;
                    } else if workspace_canvas && this.close_active_ws_terminal_context_menu(cx) {
                    } else if let Some(resolver) = this
                        .merge_resolver
                        .as_ref()
                        .filter(|_| !this.merge_resolver_minimized)
                    {
                        if matches!(
                            resolver.layer,
                            crate::state::MergeResolverLayer::ThreeWayEditor { .. }
                        ) {
                            this.close_three_way_to_list(cx);
                        } else {
                            this.minimize_merge_resolver(cx);
                        }
                    } else if this.show_cli_edit_modal {
                        this.show_cli_edit_modal = false;
                    } else if this.show_baseline_restore_confirm {
                        this.close_baseline_restore_confirm(cx);
                    } else if this.pending_repo_remove_confirm.is_some() {
                        this.cancel_pending_repo_remove(cx);
                    } else if this.stage_action_menu_open {
                        this.stage_action_menu_open = false;
                    } else if this.open_change_picker.is_some() {
                        this.open_change_picker = None;
                        this.board_change_filter_input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                    } else if this.board_stage_routes_popover_open {
                        this.board_stage_routes_popover_open = false;
                    } else if this.show_create_task_modal {
                        this.close_create_task_modal(cx);
                    } else if this.show_global_search
                        || this.force_delete_ws_confirm.is_some()
                        || this.show_unsaved_exit_modal
                        || this.show_busy_exit_modal
                        || !this.pending_rail_delete_sessions.is_empty()
                        || this.show_sessions_modal
                        || this.rename_target.is_some()
                        || this.show_new_workspace
                        || this.show_import_standard_modal
                        || this.pending_specs_modal_project_id.is_some()
                        || this.show_new_req_modal
                        || this.pending_delete_fs_target.is_some()
                        || this.show_amend_modal
                        || this.show_external_drift_diff_modal
                        || this.show_full_regenerate_confirm_modal
                        || this.show_git_ops_modal
                        || this.batch_merge_summary.is_some()
                    {
                        this.close_all_modals();
                        this.cancel_pending_exit();
                        this.batch_merge_summary = None;
                        this.show_full_regenerate_confirm_modal = false;
                        this.show_global_search = false;
                    } else if this.active_global_view.is_some() {
                        if this.settings_edit.take().is_none() {
                            this.leave_global_canvas();
                        }
                        this.global_canvas_focus.focus(window, cx);
                    } else if this.inline_create.is_some() {
                        this.cancel_inline_create(cx);
                    } else if this.file_find_open {
                        this.close_file_find_bar(window, cx);
                    } else if this.close_active_ws_terminal_search_bar(window, cx) {
                    } else {
                        this.exit_rail_multiselect(cx);
                    }
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .child(header);

        shell = if self.sidebar_collapsed {
            shell.child(
                h_flex()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .child(rail)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .h_full()
                            .overflow_hidden()
                            .child(main_pane),
                    ),
            )
        } else {
            shell.child(
                div().flex_1().overflow_hidden().child(
                    h_resizable("arbiter-main-workspace-split")
                        .child(
                            resizable_panel()
                                .size(px(220.))
                                .size_range(px(180.)..px(560.))
                                .fixed()
                                .child(rail),
                        )
                        .child(
                            resizable_panel()
                                .child(div().size_full().overflow_hidden().child(main_pane)),
                        ),
                ),
            )
        };

        if let Some(overlay) = orca_overlays::render_overlay(self, &theme, cx) {
            shell = shell.child(overlay);
        }
        if let Some(drawer) = side_chat_drawer::render(self, &theme, cx) {
            shell = shell.child(drawer);
        }
        // 全局搜索 Spotlight 悬浮层（支持「文件与符号 / 全文搜索与替换」双切页及拖拽缩放）
        if self.show_global_search {
            let (gs_w, gs_h) = self.box_size("global-search", 760.0, 480.0);
            let is_fulltext_tab = self.global_search_tab == GlobalSearchTab::FullText;

            let tabs_bar = ui_tokens::segmented_bar(&theme)
                .child(
                    ui_tokens::segmented_item_with_icon(
                        "gs-tab-files-symbols",
                        LucideIcon::FileCode,
                        "文件快速打开",
                        !is_fulltext_tab,
                        &theme,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.global_search_tab = GlobalSearchTab::FilesAndSymbols;
                        this.run_global_search(cx);
                        this.search_input.update(cx, |i, cx| i.focus(window, cx));
                        cx.notify();
                    })),
                )
                .child(
                    ui_tokens::segmented_item_with_icon(
                        "gs-tab-fulltext",
                        LucideIcon::ReplaceAll,
                        "全文搜索与替换",
                        is_fulltext_tab,
                        &theme,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.global_search_tab = GlobalSearchTab::FullText;
                        let q = this.search_input.read(cx).value().to_string();
                        if !q.trim().is_empty()
                            && this.ws_search_query_input.read(cx).value().trim().is_empty()
                        {
                            this.ws_search_query_input
                                .update(cx, |i, cx| i.set_value(q, window, cx));
                        }
                        if !this.ws_search_query_input.read(cx).value().trim().is_empty() {
                            this.run_workspace_text_search(cx);
                        }
                        this.ws_search_query_input
                            .update(cx, |i, cx| i.focus(window, cx));
                        cx.notify();
                    })),
                );

            let mut card = v_flex()
                .id("global-search-card")
                .relative()
                .occlude()
                .w(px(gs_w))
                .h(px(gs_h))
                .p_3()
                .gap_2p5()
                .rounded(px(ui_tokens::RADIUS_XL))
                .bg(tokens.surface_overlay)
                .border_1()
                .border_color(tokens.border_default)
                .shadow_xl()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .justify_between()
                        .items_center()
                        .pb_2()
                        .border_b_1()
                        .border_color(tokens.border_subtle)
                        .child(tabs_bar)
                        .child(
                            Button::new("global-search-close")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::X)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_global_search = false;
                                    cx.notify();
                                })),
                        ),
                );

            if !is_fulltext_tab {
                let mut files_col = v_flex()
                    .id("gs-files-scroll")
                    .size_full()
                    .min_h(px(120.))
                    .overflow_y_scroll()
                    .gap_0p5();
                let status = if self.quick_open_scanning {
                    "正在扫描工作区文件…".to_string()
                } else {
                    format!("文件 ({})", self.search_files.len())
                };
                files_col = files_col.child(
                    div()
                        .flex_shrink_0()
                        .pb_1()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(status),
                );
                for (i, file) in self.search_files.iter().enumerate() {
                    let path = file.abs_path.clone();
                    let rel_path = file.rel_path.clone();
                    let file_name = std::path::Path::new(&rel_path)
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_else(|| rel_path.clone());
                    let location = format!("{} · {}", file.repo_name, rel_path);
                    let tip = location.clone();
                    let is_selected = self.search_selected_idx == i;
                    let icon_color = tokens.file_icon_color(&rel_path);
                    files_col = files_col.child(
                        h_flex()
                            .id(SharedString::from(format!("gs-f-{i}")))
                            .h(px(38.))
                            .flex_shrink_0()
                            .items_center()
                            .gap_2()
                            .px_2p5()
                            .rounded(px(ui_tokens::RADIUS_MD))
                            .cursor_pointer()
                            .bg(if is_selected {
                                tokens.row_active
                            } else {
                                theme.transparent
                            })
                            .hover(|style| {
                                if is_selected {
                                    style
                                } else {
                                    style.bg(tokens.row_hover)
                                }
                            })
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                            .child(
                                Icon::new(LucideIcon::FileCode)
                                    .size(px(14.))
                                    .text_color(icon_color),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .gap(px(1.))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(tokens.text_primary)
                                            .truncate()
                                            .child(file_name),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(tokens.text_muted)
                                            .truncate()
                                            .child(location),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.jump_to_file_location(&path, 0, 0, window, cx);
                            })),
                    );
                }
                if !self.quick_open_scanning && self.search_files.is_empty() {
                    files_col = files_col.child(
                        div()
                            .px_2p5()
                            .py_3()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("未找到匹配文件"),
                    );
                }
                card = card
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Icon::new(LucideIcon::Search)
                                    .size(px(14.))
                                    .text_color(theme.muted_foreground),
                            )
                            .child(div().flex_1().child(Input::new(&self.search_input).small())),
                    )
                    .child(files_col);
            } else {
                card = card.child(
                    div()
                        .flex_1()
                        .min_h(px(160.))
                        .overflow_hidden()
                        .child(crate::search_replace::render_workspace_search_modal_pane(
                            self, cx,
                        )),
                );
            }

            card = card.child(render_box_resize_grip(
                "global-search",
                (760.0, 480.0),
                (500.0, 300.0),
                &theme,
                cx,
            ));

            shell = shell.child(
                deferred(
                    div()
                        .id("global-search-backdrop")
                        .occlude()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .pt(px(52.))
                        .bg(tokens.modal_backdrop)
                        .flex()
                        .justify_center()
                        .items_start()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.show_global_search = false;
                                cx.notify();
                            }),
                        )
                        .child(card),
                )
                .with_priority(9),
            );
        }

        if let Some(picker) = self.copy_path_picker.clone() {
            let target_hint = picker.target_label.clone();
            let key_hint = format!("1-{} / ↑↓ Enter / Esc", picker.options.len());
            let mut list = v_flex().w_full().p_1p5().gap_1();
            for (idx, opt) in picker.options.iter().enumerate() {
                let is_sel = idx == picker.selected_idx;
                let num_label = format!("{}", idx + 1);
                let opt_label = opt.label.clone();
                let opt_preview = opt.value.clone();
                list = list.child(
                    h_flex()
                        .id(SharedString::from(format!("copy-path-opt-{idx}")))
                        .w_full()
                        .px_2p5()
                        .py_2()
                        .gap_2p5()
                        .items_center()
                        .rounded(px(ui_tokens::RADIUS_MD))
                        .cursor_pointer()
                        .bg(if is_sel {
                            tokens.row_active
                        } else {
                            theme.transparent
                        })
                        .hover(|s| {
                            if is_sel {
                                s.bg(tokens.row_active)
                            } else {
                                s.bg(tokens.row_hover)
                            }
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.confirm_copy_path_picker_index(idx, cx);
                        }))
                        .child(
                            div()
                                .w(px(20.))
                                .h(px(20.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.))
                                .bg(if is_sel {
                                    theme.primary
                                } else {
                                    theme.muted
                                })
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if is_sel {
                                    theme.primary_foreground
                                } else {
                                    theme.muted_foreground
                                })
                                .child(num_label),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .font_weight(if is_sel {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(theme.foreground)
                                .child(opt_label),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_right()
                                .text_xs()
                                .font_family("Menlo")
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(opt_preview),
                        ),
                );
            }

            let card = v_flex()
                .id("copy-path-picker-card")
                .w(px(540.))
                .max_w(px(580.))
                .rounded(px(ui_tokens::RADIUS_XL))
                .bg(tokens.surface_overlay)
                .border_1()
                .border_color(tokens.border_subtle)
                .shadow_lg()
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    h_flex()
                        .w_full()
                        .px_3p5()
                        .py_2p5()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .border_b_1()
                        .border_color(tokens.border_subtle)
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w(px(0.))
                                .items_center()
                                .gap_2()
                                .child(
                                    Icon::new(LucideIcon::Copy)
                                        .size(px(14.))
                                        .text_color(theme.primary),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child("复制路径/引用"),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .truncate()
                                        .child(target_hint),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(key_hint),
                        ),
                )
                .child(list);

            shell = shell.child(
                deferred(
                    div()
                        .id("copy-path-picker-backdrop")
                        .occlude()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .pt(px(88.))
                        .bg(tokens.modal_backdrop)
                        .flex()
                        .justify_center()
                        .items_start()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.close_copy_path_picker(cx);
                            }),
                        )
                        .child(card),
                )
                .with_priority(14),
            );
        }

        if let Some(modal) = modals::render_modal_overlay(self, window, cx) {
            shell = shell.child(modal);
        }

        if let Some(merge_modal) =
            merge_resolver_modal::render_merge_resolver_modal(self, window, cx)
        {
            shell = shell.child(merge_modal);
        }

        if let Some(lightbox) = &self.mermaid_lightbox {
            let weak_update = cx.weak_entity();
            let weak_close = cx.weak_entity();
            let overlay = crate::mermaid_plugin::render_mermaid_lightbox_overlay(
                lightbox,
                window,
                &theme,
                move |f, _, cx| {
                    if let Some(ent) = weak_update.upgrade() {
                        ent.update(cx, |app, cx| app.update_mermaid_lightbox(f, cx));
                    }
                },
                move |_, cx| {
                    if let Some(ent) = weak_close.upgrade() {
                        ent.update(cx, |app, cx| app.close_mermaid_lightbox(cx));
                    }
                },
            );
            shell = shell.child(overlay);
        }

        // 右下角轻量自动消失 Toast（不挤压界面布局）
        if let Some((is_err, msg)) = &self.status_banner {
            let (is_err, msg, copy_cmd, copied) = (
                *is_err,
                msg.clone(),
                self.status_banner_copy_cmd.clone(),
                self.status_banner_copied,
            );
            let tone = if is_err { &tokens.danger } else { &tokens.success };
            let icon = if is_err {
                LucideIcon::CircleAlert
            } else {
                LucideIcon::CircleCheck
            };
            let max_w = if copy_cmd.is_some() { px(560.) } else { px(440.) };
            let mut body = v_flex()
                .flex_1()
                .min_w(px(0.))
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .line_height(px(17.))
                        .text_color(tokens.text_primary)
                        .child(msg),
                );
            if let Some(cmd) = copy_cmd {
                body = body
                    .child(
                        div()
                            .w_full()
                            .min_w(px(0.))
                            .px_2()
                            .py_1p5()
                            .rounded(px(ui_tokens::RADIUS_SM))
                            .bg(tokens.surface_elevated)
                            .border_1()
                            .border_color(tokens.border_subtle)
                            .font_family("Menlo")
                            .text_xs()
                            .line_height(px(16.))
                            .text_color(tokens.text_primary)
                            .child(cmd.clone()),
                    )
                    .child(
                        h_flex().justify_end().child(
                            Button::new("banner-copy-cmd")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(if copied {
                                    LucideIcon::Check
                                } else {
                                    LucideIcon::Copy
                                })
                                .label(if copied { "已复制" } else { "复制命令" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(cmd.clone()));
                                    this.status_banner_copied = true;
                                    cx.notify();
                                })),
                        ),
                    );
            }
            shell = shell.child(
                deferred(
                    h_flex()
                        .id("arbiter-floating-toast")
                        .occlude()
                        .absolute()
                        .bottom(px(56.))
                        .right_4()
                        .max_w(max_w)
                        .px_3()
                        .py_2p5()
                        .gap_2p5()
                        .items_start()
                        .rounded(px(ui_tokens::RADIUS_XL))
                        .bg(tokens.surface_overlay)
                        .border_1()
                        .border_color(tone.border)
                        .shadow_lg()
                        .child(
                            div()
                                .pt(px(1.))
                                .flex_shrink_0()
                                .child(Icon::new(icon).size(px(15.)).text_color(tone.fg)),
                        )
                        .child(body)
                        .child(
                            div()
                                .id("banner-dismiss")
                                .w(px(20.))
                                .h(px(20.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_sm()
                                .cursor_pointer()
                                .text_color(theme.muted_foreground)
                                .hover(|s| s.bg(theme.accent).text_color(theme.foreground))
                                .child(Icon::new(LucideIcon::X).size(px(12.)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.clear_notice(cx);
                                })),
                        ),
                )
                .with_priority(20),
            );
        }

        shell
    }
}

fn tab_btn(
    label: &'static str,
    icon: Option<LucideIcon>,
    target: MainTab,
    current: Option<&MainTab>,
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> impl IntoElement {
    tab_btn_owned(
        label.to_string(),
        label.to_string(),
        icon,
        target,
        current,
        theme,
        cx,
    )
}

fn tab_btn_owned(
    key: String,
    label: String,
    icon: Option<LucideIcon>,
    target: MainTab,
    current: Option<&MainTab>,
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> Stateful<Div> {
    let active = current == Some(&target);
    let id = SharedString::from(format!("nav-tab-{key}"));
    let item = match icon {
        Some(ic) => ui_tokens::segmented_item_with_icon(id, ic, label, active, theme),
        None => ui_tokens::segmented_item(id, label, active, theme),
    };
    item.px_3()
        .on_mouse_down(MouseButton::Left, |_, window, _| {
            window.prevent_default();
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.switch_main_tab(target.clone(), false, cx);
            cx.notify();
        }))
}

struct ArbiterAssets;

impl gpui_kit::AssetSource for ArbiterAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if let Some(bytes) = crate::ui_tokens::brand_svg_bytes(path) {
            return Ok(Some(std::borrow::Cow::Borrowed(bytes)));
        }
        gpui_kit::assets::AllAssets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut items = gpui_kit::assets::AllAssets.list(path)?;
        if path.is_empty() || path.starts_with("brands") {
            for p in [
                "brands/agy.svg",
                "brands/claude.svg",
                "brands/openai.svg",
                "brands/cursor.svg",
                "brands/grok.svg",
                "brands/copilot.svg",
                "brands/qwen.svg",
                "brands/kimi.svg",
                "brands/opencode.svg",
                "brands/cline.svg",
                "brands/codebuddy.svg",
                "brands/pi.svg",
                "brands/qodercli.svg",
                "brands/mimo.svg",
                "brands/hermes.svg",
            ] {
                if p.starts_with(path) {
                    items.push(SharedString::from(p));
                }
            }
        }
        Ok(items)
    }
}

/// 数据目录架构版本不兼容或风味冲突时的轻量阻断提示视图
struct StartupBlockView {
    error: arbiter_workspace::StartupGuardError,
}

fn format_startup_flavor_label(flavor_id: &str) -> String {
    match flavor_id {
        "standard" => "正式版 (standard)".to_string(),
        "test" => "测试版 (test)".to_string(),
        other => other.to_string(),
    }
}

impl Render for StartupBlockView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let tokens = ui_tokens::UiTokens::from_theme(&theme);
        let app_name = arbiter_workspace::app_display_name();
        let err = &self.error;
        let (heading, subtitle, row1_label, row1_value, row2_label, row2_value, hint_text) =
            match &err.reason {
                arbiter_workspace::StartupGuardReason::SchemaTooNew => (
                    "数据目录版本不兼容",
                    "检测到数据目录架构版本高于当前程序支持范围，已阻止降级运行。",
                    "当前程序版本",
                    format!("v{} (schema v{})", err.current_version, err.current_schema_version),
                    "数据目录版本",
                    format!("v{} (schema v{})", err.stored_version, err.stored_schema_version),
                    format!(
                        "请升级 {app_name} 到兼容或更高版本（v{} 及以上）后重新启动。",
                        err.stored_version
                    ),
                ),
                arbiter_workspace::StartupGuardReason::FlavorMismatch {
                    stored_flavor,
                    current_flavor,
                } => {
                    let guard_file = err.home_path.join("last_run.json");
                    (
                        "数据目录风味冲突",
                        "检测到数据目录所属应用风味与当前运行程序不一致，已阻止混用启动。",
                        "当前程序风味",
                        format_startup_flavor_label(current_flavor),
                        "目录记录风味",
                        format_startup_flavor_label(stored_flavor),
                        format!(
                            "建议取消自定义 ARBITER_HOME 环境变量，或在确认数据归属无误后手动删除 {} 再重启。",
                            guard_file.display()
                        ),
                    )
                }
            };

        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                TitleBar::new()
                    .h(px(ui_tokens::TITLE_BAR_H))
                    .bg(theme.title_bar)
                    .border_color(theme.title_bar_border)
                    .child(
                        h_flex()
                            .w_full()
                            .h_full()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(tokens.text_secondary)
                                    .child(app_name),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .p_6()
                    .justify_between()
                    .gap_4()
                    .child(
                        v_flex()
                            .gap_4()
                            .child(
                                h_flex()
                                    .gap_3()
                                    .items_center()
                                    .child(
                                        div()
                                            .w(px(36.))
                                            .h(px(36.))
                                            .rounded(px(ui_tokens::RADIUS_LG))
                                            .bg(tokens.danger.bg)
                                            .border_1()
                                            .border_color(tokens.danger.border)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                Icon::new(LucideIcon::TriangleAlert)
                                                    .size(px(18.))
                                                    .text_color(tokens.danger.fg),
                                            ),
                                    )
                                    .child(
                                        v_flex()
                                            .gap_0p5()
                                            .child(
                                                div()
                                                    .text_base()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.foreground)
                                                    .child(heading),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(subtitle),
                                            ),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .p_3p5()
                                    .gap_2()
                                    .rounded(px(ui_tokens::RADIUS_LG))
                                    .bg(tokens.surface_elevated)
                                    .border_1()
                                    .border_color(tokens.border_default)
                                    .text_xs()
                                    .child(
                                        h_flex()
                                            .justify_between()
                                            .gap_3()
                                            .child(
                                                div()
                                                    .text_color(theme.muted_foreground)
                                                    .child(row1_label),
                                            )
                                            .child(
                                                div()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .child(row1_value),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .justify_between()
                                            .gap_3()
                                            .child(
                                                div()
                                                    .text_color(theme.muted_foreground)
                                                    .child(row2_label),
                                            )
                                            .child(
                                                div()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(tokens.danger.fg)
                                                    .child(row2_value),
                                            ),
                                    )
                                    .child(
                                        v_flex()
                                            .gap_1()
                                            .pt_1()
                                            .border_t_1()
                                            .border_color(tokens.border_subtle)
                                            .child(
                                                div()
                                                    .text_color(theme.muted_foreground)
                                                    .child("数据目录路径"),
                                            )
                                            .child(
                                                div()
                                                    .text_color(tokens.text_secondary)
                                                    .child(err.home_path.display().to_string()),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(tokens.text_secondary)
                                    .child(hint_text),
                            ),
                    )
                    .child(
                        h_flex().w_full().justify_end().child(
                            Button::new("startup-block-quit")
                                .primary()
                                .label("退出")
                                .on_click(|_, _, cx| {
                                    cx.quit();
                                }),
                        ),
                    ),
            )
    }
}

fn run_startup_block_window(guard_err: arbiter_workspace::StartupGuardError) {
    gpui_kit::application()
        .with_assets(ArbiterAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_kit::component::set_locale("zh-CN");
            install_arbiter_modern_theme(cx);
            let app_name = arbiter_workspace::app_display_name();
            #[cfg(target_os = "macos")]
            cx.bind_keys([KeyBinding::new("cmd-q", QuitApp, None)]);
            #[cfg(not(target_os = "macos"))]
            cx.bind_keys([KeyBinding::new("ctrl-q", QuitApp, None)]);
            cx.on_action(|_: &QuitApp, cx| cx.quit());
            cx.set_menus(vec![Menu::new(app_name).items(vec![MenuItem::action(
                format!("退出 {app_name}"),
                QuitApp,
            )])]);

            let (block_title, window_height) = match &guard_err.reason {
                arbiter_workspace::StartupGuardReason::SchemaTooNew => {
                    ("数据目录版本不兼容", px(380.))
                }
                arbiter_workspace::StartupGuardReason::FlavorMismatch { .. } => {
                    ("数据目录风味冲突", px(430.))
                }
            };

            let mut options = TitleBar::window_options();
            options.app_id = Some(arbiter_workspace::app_id().to_string());
            options.is_resizable = false;
            options.window_bounds = Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(560.), window_height),
                cx,
            )));
            if let Some(tb) = options.titlebar.as_mut() {
                tb.title = Some(SharedString::from(format!("{app_name} - {block_title}")));
                tb.traffic_light_position = Some(point(px(12.0), px(12.0)));
            }
            let err_for_view = guard_err.clone();
            gpui_kit::open_window(options, cx, |window, cx| {
                window.on_window_should_close(cx, |_, cx| {
                    cx.quit();
                    true
                });
                cx.new(|_| StartupBlockView {
                    error: err_for_view,
                })
            })
            .expect("打开数据目录阻断提示窗口失败");
        });
}

fn main() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "{}\n\n\
             用法:\n  arbiter [project_dir]\n  arbiter --self-check <project_dir>\n  arbiter -V, --version         显示当前版本",
            arbiter_workspace::app_display_name()
        );
        return;
    }
    if args.iter().any(|a| a == "-V" || a == "--version") {
        println!("arbiter {}", arbiter_workspace::CURRENT_VERSION);
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--self-check") {
        let dir = args
            .get(pos + 1)
            .map(|s| normalize_user_path(s))
            .unwrap_or_else(|| PathBuf::from("."));
        if let Err(e) = run_self_check(&dir) {
            eprintln!("自检失败: {e:#}");
            std::process::exit(1);
        }
        return;
    }

    if let Err(guard_err) = arbiter_workspace::check_startup_schema_guard(true) {
        run_startup_block_window(guard_err);
        return;
    }

    crate::updater::reconcile_pending_install_intent();

    let initial_project = args
        .iter()
        .skip(1)
        .find(|a| !a.starts_with('-'))
        .map(|s| normalize_user_path(s));
    gpui_kit::application()
        .with_assets(ArbiterAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_kit::component::set_locale("zh-CN");
            install_arbiter_modern_theme(cx);
            TooltipDefaults::new()
                .with_show_delay(Duration::from_millis(220))
                .install(cx);

            bind_app_shortcuts(cx);
            cx.set_menus(build_app_menus());

            let mut options = TitleBar::window_options();
            options.app_id = Some(arbiter_workspace::app_id().to_string());
            options.window_bounds = Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1420.), px(900.)),
                cx,
            )));
            if let Some(tb) = options.titlebar.as_mut() {
                tb.title = Some(SharedString::from(arbiter_workspace::app_display_name()));
                tb.traffic_light_position = Some(point(px(12.0), px(12.0)));
            }
            let (window_handle, app_entity) = gpui_kit::open_window(options, cx, |window, cx| {
                let app = cx.new(|cx| {
                    let app = ArbiterApp::new(initial_project, window, cx);
                    app.apply_app_appearance(window, cx);
                    cx.observe_window_appearance(window, |app, window, cx| {
                        if app.app_prefs.theme_mode == crate::state::AppThemeMode::FollowSystem {
                            app.apply_app_appearance(window, cx);
                        }
                    })
                    .detach();
                    app
                });
                let app_for_close = app.clone();
                window.on_window_should_close(cx, move |_window, cx| {
                    app_for_close.update(cx, |state, cx| state.handle_window_should_close(cx))
                });
                app
            })
            .expect("打开 Arbiter 主窗口失败");

            register_app_menu_handlers(cx, app_entity, window_handle);
        });
}

const ARBITER_MODERN_THEMES_JSON: &str = r##"{
  "name": "Arbiter Modern",
  "themes": [
    {
      "is_default": true,
      "name": "Arbiter Light",
      "mode": "light",
      "radius": 6,
      "radius.lg": 10,
      "colors": {
        "background": "#fbfbfc",
        "foreground": "#111827",
        "sidebar.background": "#f3f4f6",
        "sidebar.foreground": "#1f2937",
        "sidebar.border": "#e4e7ec",
        "sidebar.accent.background": "#e9ecf1",
        "sidebar.accent.foreground": "#111827",
        "sidebar.primary.background": "#2563eb",
        "sidebar.primary.foreground": "#ffffff",
        "title_bar.background": "#f3f4f6",
        "title_bar.border": "#e4e7ec",
        "status_bar.background": "#f3f4f6",
        "status_bar.border": "#e4e7ec",
        "border": "#e4e7ec",
        "input.border": "#d5d9e2",
        "window.border": "#e4e7ec",
        "primary.background": "#2563eb",
        "primary.hover.background": "#1d4ed8",
        "primary.active.background": "#1e40af",
        "primary.foreground": "#ffffff",
        "secondary.background": "#eceef2",
        "secondary.hover.background": "#e2e5eb",
        "secondary.active.background": "#d5d9e2",
        "secondary.foreground": "#1f2937",
        "accent.background": "#ebedf1",
        "accent.foreground": "#111827",
        "muted.background": "#e8eaef",
        "muted.foreground": "#6b7280",
        "popover.background": "#ffffff",
        "popover.foreground": "#111827",
        "list.background": "#fbfbfc",
        "list.hover.background": "#eff1f5",
        "list.active.background": "#ebf2ff",
        "list.active.border": "#2563eb",
        "ring": "#2563eb70",
        "selection.background": "#2563eb2e",
        "caret": "#2563eb",
        "drag_border": "#2563eb",
        "drop_target.background": "#2563eb20"
      },
      "highlight": {
        "editor.foreground": "#111827",
        "editor.background": "#fbfbfc",
        "editor.active_line.background": "#f3f5f8",
        "editor.line_number": "#9ca3af",
        "editor.active_line_number": "#374151",
        "syntax": {
          "attribute": { "color": "#b45309" },
          "boolean": { "color": "#dc2626" },
          "comment": { "color": "#9ca3af" },
          "comment.doc": { "color": "#6b7280" },
          "constant": { "color": "#d97706" },
          "constructor": { "color": "#2563eb" },
          "function": { "color": "#1d4ed8" },
          "keyword": { "color": "#7c3aed" },
          "number": { "color": "#0369a1" },
          "string": { "color": "#047857" },
          "type": { "color": "#6d28d9" },
          "property": { "color": "#374151" },
          "variable": { "color": "#111827" }
        }
      }
    },
    {
      "is_default": true,
      "name": "Arbiter Dark",
      "mode": "dark",
      "radius": 6,
      "radius.lg": 10,
      "colors": {
        "background": "#13151a",
        "foreground": "#edeff4",
        "sidebar.background": "#0e1014",
        "sidebar.foreground": "#cfd5e0",
        "sidebar.border": "#222630",
        "sidebar.accent.background": "#1a1d25",
        "sidebar.accent.foreground": "#f8fafc",
        "sidebar.primary.background": "#3b82f6",
        "sidebar.primary.foreground": "#ffffff",
        "title_bar.background": "#0e1014",
        "title_bar.border": "#222630",
        "status_bar.background": "#0e1014",
        "status_bar.border": "#222630",
        "border": "#222630",
        "input.border": "#2d323f",
        "window.border": "#222630",
        "primary.background": "#3b82f6",
        "primary.hover.background": "#60a5fa",
        "primary.active.background": "#2563eb",
        "primary.foreground": "#ffffff",
        "secondary.background": "#1d2029",
        "secondary.hover.background": "#262a36",
        "secondary.active.background": "#2f3543",
        "secondary.foreground": "#e2e8f0",
        "accent.background": "#1a1d25",
        "accent.foreground": "#f3f4f6",
        "muted.background": "#191c24",
        "muted.foreground": "#8690a2",
        "popover.background": "#191c23",
        "popover.foreground": "#f3f4f6",
        "list.background": "#13151a",
        "list.hover.background": "#1a1d25",
        "list.active.background": "#3b82f624",
        "list.active.border": "#3b82f6",
        "ring": "#3b82f670",
        "selection.background": "#3b82f63d",
        "caret": "#60a5fa",
        "drag_border": "#3b82f6",
        "drop_target.background": "#3b82f624"
      },
      "highlight": {
        "editor.foreground": "#edeff4",
        "editor.background": "#13151a",
        "editor.active_line.background": "#191c23",
        "editor.line_number": "#525b6e",
        "editor.active_line_number": "#cbd5e1",
        "syntax": {
          "attribute": { "color": "#fbbf24" },
          "boolean": { "color": "#f87171" },
          "comment": { "color": "#6b7280" },
          "comment.doc": { "color": "#9ca3af" },
          "constant": { "color": "#f59e0b" },
          "constructor": { "color": "#c084fc" },
          "function": { "color": "#60a5fa" },
          "keyword": { "color": "#a78bfa" },
          "number": { "color": "#38bdf8" },
          "string": { "color": "#4ade80" },
          "type": { "color": "#c084fc" },
          "property": { "color": "#cbd5e1" },
          "variable": { "color": "#edeff4" }
        }
      }
    }
  ]
}"##;

fn install_arbiter_modern_theme(cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    if let Err(err) = registry.load_themes_from_str(ARBITER_MODERN_THEMES_JSON) {
        eprintln!("加载主题失败: {err:#}");
        return;
    }
    let light = registry.themes().get("Arbiter Light").cloned();
    let dark = registry.themes().get("Arbiter Dark").cloned();
    let theme = Theme::global_mut(cx);
    if let Some(l) = light {
        theme.light_theme = l;
    }
    if let Some(d) = dark {
        theme.dark_theme = d;
    }
    theme.radius = px(6.);
    theme.radius_lg = px(10.);
    Theme::sync_system_appearance(None, cx);
}

fn bind_app_shortcuts(cx: &mut App) {
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-,", OpenGeneralSettings, None),
        KeyBinding::new("cmd-s", SaveActiveFile, None),
        KeyBinding::new("alt-cmd-s", SaveAllFiles, None),
        KeyBinding::new("cmd-p", GlobalSearch, None),
        KeyBinding::new("cmd-shift-f", GlobalSearchReplace, None),
        KeyBinding::new("alt-cmd-f", GlobalSearchReplace, None),
        KeyBinding::new("cmd-\\", ToggleSidebar, None),
        KeyBinding::new("cmd-h", HideApp, None),
        KeyBinding::new("alt-cmd-h", HideOtherApps, None),
        KeyBinding::new("cmd-q", QuitApp, None),
    ]);
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-,", OpenGeneralSettings, None),
        KeyBinding::new("ctrl-s", SaveActiveFile, None),
        KeyBinding::new("ctrl-alt-s", SaveAllFiles, None),
        KeyBinding::new("ctrl-shift-p", GlobalSearch, None),
        KeyBinding::new("ctrl-shift-h", GlobalSearchReplace, None),
        KeyBinding::new("ctrl-\\", ToggleSidebar, None),
        KeyBinding::new("ctrl-q", QuitApp, None),
    ]);
    crate::terminal_view::bind_terminal_keys(cx);
}

fn build_app_menus() -> Vec<Menu> {
    let app_name = arbiter_workspace::app_display_name();
    let mut app_items = vec![
        MenuItem::action(format!("关于 {app_name}"), AboutArbiter),
        MenuItem::action("检查更新...", CheckForUpdates),
        MenuItem::separator(),
        MenuItem::action("设置...", OpenGeneralSettings),
        MenuItem::action("CLI / Agent 设置...", OpenCliSettings),
        MenuItem::action("会话管理...", OpenSessionsModal),
    ];
    #[cfg(target_os = "macos")]
    app_items.extend([
        MenuItem::separator(),
        MenuItem::os_submenu("服务", SystemMenuType::Services),
        MenuItem::separator(),
        MenuItem::action(format!("隐藏 {app_name}"), HideApp),
        MenuItem::action("隐藏其他应用", HideOtherApps),
        MenuItem::action("显示全部", ShowAllApps),
    ]);
    app_items.extend([
        MenuItem::separator(),
        MenuItem::action(format!("退出 {app_name}"), QuitApp),
    ]);

    let mut file_items = vec![
        MenuItem::action("添加根项目...", AddRootProject),
        MenuItem::action("新建工作区...", NewWorkspace),
    ];
    if arbiter_workspace::is_test_flavor() {
        file_items.push(MenuItem::action(
            "从正式版导入...",
            ImportFromStandardFlavor,
        ));
    }
    file_items.extend([
        MenuItem::action("新建文件...", NewCodeFile),
        MenuItem::action("会话管理...", OpenSessionsModal),
        MenuItem::separator(),
        MenuItem::action("保存文件", SaveActiveFile),
        MenuItem::action("全部保存", SaveAllFiles),
        MenuItem::action("开启/关闭自动保存", ToggleAutoSave),
    ]);

    vec![
        Menu::new(app_name).items(app_items),
        Menu::new("文件").items(file_items),
        Menu::new("编辑").items(vec![
            MenuItem::os_action("撤销", gpui_kit::component::input::Undo, OsAction::Undo),
            MenuItem::os_action("重做", gpui_kit::component::input::Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("剪切", gpui_kit::component::input::Cut, OsAction::Cut),
            MenuItem::os_action("复制", gpui_kit::component::input::Copy, OsAction::Copy),
            MenuItem::os_action("粘贴", gpui_kit::component::input::Paste, OsAction::Paste),
            MenuItem::os_action(
                "全选",
                gpui_kit::component::input::SelectAll,
                OsAction::SelectAll,
            ),
            MenuItem::separator(),
            MenuItem::action("文件内查找...", FindInFile),
            MenuItem::action("文件内替换...", ReplaceInFile),
            MenuItem::action("工作区全局搜索与替换...", GlobalSearchReplace),
        ]),
        Menu::new("视图").items(vec![
            MenuItem::action("全局搜索...", GlobalSearch),
            MenuItem::action("切换侧边栏", ToggleSidebar),
            MenuItem::separator(),
            MenuItem::action("终端视图", SwitchTabSwarm),
            MenuItem::action("看板视图", SwitchTabBoard),
            MenuItem::action("文件视图", SwitchTabCode),
            MenuItem::action("Git 变更", SwitchTabDiff),
            MenuItem::action("切换文件页终端", ToggleCodeTerminal),
        ]),
        Menu::new("Git").items(vec![
            MenuItem::action("拉取全部仓库", GitPullAll),
            MenuItem::action("合并分支...", GitMergeMaster),
            MenuItem::action("分支与暂存...", GitOpenBranchesModal),
        ]),
        Menu::new("帮助").items(vec![
            MenuItem::action("检查更新...", CheckForUpdates),
            MenuItem::action(format!("关于 {app_name}"), AboutArbiter),
        ]),
    ]
}

fn register_app_menu_handlers(
    cx: &mut App,
    app: Entity<ArbiterApp>,
    window_handle: AnyWindowHandle,
) {
    {
        let a = app.clone();
        cx.on_action(move |_: &AboutArbiter, cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                a.update(cx, |state, cx| {
                    state.open_global_canvas(
                        GlobalCanvasView::Settings(SettingsSection::AboutAndUpdates),
                        window,
                        cx,
                    );
                });
            });
        });
    }
    {
        let a = app.clone();
        cx.on_action(move |_: &CheckForUpdates, cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                a.update(cx, |state, cx| state.open_update_settings(true, window, cx));
            });
        });
    }
    {
        let a = app.clone();
        cx.on_action(move |_: &OpenGeneralSettings, cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                a.update(cx, |state, cx| {
                    state.open_settings_section(SettingsSection::General, window, cx);
                });
            });
        });
    }
    {
        let a = app.clone();
        let wh = window_handle;
        cx.on_action(move |_: &OpenCliSettings, cx| {
            let _ = wh.update(cx, |_, window, cx| {
                a.update(cx, |state, cx| {
                    state.open_settings_section(SettingsSection::Agents, window, cx);
                });
            });
        });
    }
    {
        let a = app.clone();
        let wh = window_handle;
        cx.on_action(move |_: &OpenSessionsModal, cx| {
            let _ = wh.update(cx, |_, window, cx| {
                a.update(cx, |state, cx| {
                    state.open_settings_section(SettingsSection::Sessions, window, cx)
                });
            });
        });
    }
    {
        let a = app.clone();
        cx.on_action(move |_: &AddRootProject, cx| {
            a.update(cx, |state, cx| {
                state.close_all_modals();
                state.browse_root_project(cx);
                cx.notify();
            });
        });
    }
    {
        let a = app.clone();
        cx.on_action(move |_: &NewWorkspace, cx| {
            a.update(cx, |state, cx| {
                state.close_all_modals();
                state.new_ws_spec_hub_branch_preset = None;
                state.show_new_workspace = true;
                cx.notify();
            });
        });
    }
    if arbiter_workspace::is_test_flavor() {
        let a = app.clone();
        cx.on_action(move |_: &ImportFromStandardFlavor, cx| {
            a.update(cx, |state, cx| state.open_import_standard_modal(cx));
        });
    }
    {
        let a = app.clone();
        let wh = window_handle;
        cx.on_action(move |_: &NewCodeFile, cx| {
            let _ = wh.update(cx, |_, window, cx| {
                a.update(cx, |state, cx| {
                    if state.active_tab == MainTab::Board {
                        if state.active_board_sub_view() == BoardSubView::Bugs {
                            state.open_bug_modal(window, cx);
                        } else {
                            state.open_create_task_modal(window, cx);
                        }
                        cx.notify();
                    } else {
                        state.begin_inline_create(None, false, window, cx);
                    }
                });
            });
        });
    }
    {
        let a = app.clone();
        cx.on_action(move |_: &SaveActiveFile, cx| {
            a.update(cx, |state, cx| {
                if matches!(state.active_tab, MainTab::Code | MainTab::Diff)
                    && state.current_file.is_some()
                {
                    state.save_current_code_file(cx);
                }
            });
        });
    }
    {
        let a = app.clone();
        cx.on_action(move |_: &SaveAllFiles, cx| {
            a.update(cx, |state, cx| state.save_all_open_files(cx));
        });
    }
    {
        let a = app.clone();
        cx.on_action(move |_: &ToggleAutoSave, cx| {
            a.update(cx, |state, cx| state.toggle_editor_auto_save(cx));
        });
    }
    {
        let a = app.clone();
        let wh = window_handle;
        cx.on_action(move |_: &FindInFile, cx| {
            let _ = wh.update(cx, |_, window, cx| {
                a.update(cx, |state, cx| {
                    state.trigger_editor_find_or_replace(false, window, cx);
                });
            });
        });
    }
    {
        let a = app.clone();
        let wh = window_handle;
        cx.on_action(move |_: &ReplaceInFile, cx| {
            let _ = wh.update(cx, |_, window, cx| {
                a.update(cx, |state, cx| {
                    state.trigger_editor_find_or_replace(true, window, cx);
                });
            });
        });
    }
    {
        let a = app.clone();
        let wh = window_handle;
        cx.on_action(move |_: &GlobalSearchReplace, cx| {
            let _ = wh.update(cx, |_, window, cx| {
                a.update(cx, |state, cx| {
                    state.open_workspace_search_replace(window, cx);
                });
            });
        });
    }
    {
        let a = app.clone();
        let wh = window_handle;
        cx.on_action(move |_: &GlobalSearch, cx| {
            let _ = wh.update(cx, |_, window, cx| {
                a.update(cx, |state, cx| {
                    state.copy_path_picker = None;
                    state.show_global_search = !state.show_global_search;
                    if state.show_global_search {
                        state.global_search_tab = GlobalSearchTab::FilesAndSymbols;
                        state.run_global_search(cx);
                        state.search_input.update(cx, |i, cx| i.focus(window, cx));
                    }
                    cx.notify();
                });
            });
        });
    }
    {
        let a = app.clone();
        cx.on_action(move |_: &ToggleSidebar, cx| {
            a.update(cx, |state, cx| {
                state.sidebar_collapsed = !state.sidebar_collapsed;
                cx.notify();
            });
        });
    }
    {
        let a = app.clone();
        cx.on_action(move |_: &SwitchTabSwarm, cx| {
            a.update(cx, |state, cx| {
                state.switch_main_tab(MainTab::Swarm, false, cx);
                cx.notify();
            });
        });
    }
    {
        let a = app.clone();
        cx.on_action(move |_: &SwitchTabBoard, cx| {
            a.update(cx, |state, cx| {
                state.switch_main_tab(MainTab::Board, false, cx);
                cx.notify();
            });
        });
    }
    {
        let a = app.clone();
        cx.on_action(move |_: &SwitchTabCode, cx| {
            a.update(cx, |state, cx| {
                state.switch_main_tab(MainTab::Code, false, cx);
                cx.notify();
            });
        });
    }
    {
        let a = app.clone();
        cx.on_action(move |_: &SwitchTabDiff, cx| {
            a.update(cx, |state, cx| {
                state.code_sub_mode = CodeSubMode::Changes;
                state.switch_main_tab(MainTab::Code, false, cx);
                cx.notify();
            });
        });
    }
    {
        let a = app.clone();
        cx.on_action(move |_: &ToggleCodeTerminal, cx| {
            a.update(cx, |state, cx| {
                if matches!(state.active_tab, MainTab::Code | MainTab::Diff) {
                    state.code_terminal_open = !state.code_terminal_open;
                } else {
                    state.code_terminal_open = true;
                    state.switch_main_tab(MainTab::Code, false, cx);
                }
                cx.notify();
            });
        });
    }
    {
        let a = app.clone();
        cx.on_action(move |_: &GitPullAll, cx| {
            a.update(cx, |state, cx| state.pull_workspace_repos(None, cx));
        });
    }
    {
        let a = app.clone();
        cx.on_action(move |_: &GitMergeMaster, cx| {
            a.update(cx, |state, cx| {
                state.open_git_ops_modal(None, cx);
            });
        });
    }
    {
        let a = app.clone();
        cx.on_action(move |_: &GitOpenBranchesModal, cx| {
            a.update(cx, |state, cx| state.open_git_ops_modal(None, cx));
        });
    }
    cx.on_action(|_: &HideApp, cx| cx.hide());
    cx.on_action(|_: &HideOtherApps, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAllApps, cx| cx.unhide_other_apps());
    cx.on_action(move |_: &QuitApp, cx| {
        let should_quit = app.update(cx, |state, cx| state.handle_window_should_close(cx));
        if should_quit {
            cx.quit();
        }
    });
}
