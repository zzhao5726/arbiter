use arbiter_swarm::{AgentState, WorkspaceAggregatedState, phase_tag_display_label};
use arbiter_workspace::{RootProject, Workspace, WorkspaceKind};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::state::{
    ArbiterApp, GlobalCanvasView, LibraryTab, LspSettingsTab, RailPinnedEntry, RailSessionEntry,
    RenameTarget, SettingsSection,
};
use crate::ui_tokens;

#[derive(Clone)]
struct DraggedProject {
    id: uuid::Uuid,
    name: String,
}

impl Render for DraggedProject {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        h_flex()
            .px_2p5()
            .py_1()
            .gap_1p5()
            .items_center()
            .rounded_md()
            .bg(theme.popover.opacity(0.92))
            .border_1()
            .border_color(theme.primary.opacity(0.5))
            .shadow_lg()
            .child(
                Icon::new(LucideIcon::Folder)
                    .size(px(12.))
                    .text_color(theme.primary),
            )
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(self.name.clone()),
            )
    }
}

#[derive(Clone)]
struct DraggedWorkspace {
    project_id: uuid::Uuid,
    workspace_id: uuid::Uuid,
    name: String,
    is_worktree: bool,
}

impl Render for DraggedWorkspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        h_flex()
            .px_2p5()
            .py_1()
            .gap_1p5()
            .items_center()
            .rounded_md()
            .bg(theme.popover.opacity(0.92))
            .border_1()
            .border_color(theme.primary.opacity(0.5))
            .shadow_lg()
            .child(
                Icon::new(LucideIcon::Layers)
                    .size(px(12.))
                    .text_color(theme.primary),
            )
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .child(self.name.clone()),
            )
    }
}

#[derive(Clone)]
struct DraggedSession {
    entry: RailSessionEntry,
}

impl Render for DraggedSession {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (agent_icon, agent_color) =
            ui_tokens::provider_icon_and_color(&self.entry.provider_id, &theme);
        h_flex()
            .max_w(px(220.))
            .px_2p5()
            .py_1()
            .gap_1p5()
            .items_center()
            .rounded_md()
            .bg(theme.popover.opacity(0.94))
            .border_1()
            .border_color(theme.primary.opacity(0.5))
            .shadow_lg()
            .child(agent_icon.size(px(12.)).text_color(agent_color))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .child(self.entry.title.clone()),
            )
    }
}

/// 渲染双层工作区左侧边栏（RootProject -> Physical / Virtual Workspaces + 实用管理菜单）
pub fn render_workspace_rail(
    app: &mut ArbiterApp,
    _window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> impl IntoElement {
    let projects = app.projects();
    app.ensure_rail_sessions_cached(&projects);
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);

    let active_ws_id = app.active_workspace_id;
    let app_weak = cx.weak_entity();

    let mut rail = v_flex()
        .size_full()
        .overflow_hidden()
        .bg(theme.sidebar)
        .border_r_1()
        .border_color(theme.border)
        .px_2p5()
        .py_2()
        .gap_2()
        .child(
            // 顶部清爽标题与轻量图标操作区（项目 · 工作空间 · 会话三级树）
            h_flex()
                .px_1()
                .py_0p5()
                .justify_between()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child("项目与工作空间"),
                )
                .child(
                    h_flex()
                        .gap_0p5()
                        .items_center()
                        .child(
                            Button::new("rail-refresh-sessions")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::RefreshCw)
                                .disabled(app.rail_sessions_scanning)
                                .tooltip(if app.rail_sessions_scanning {
                                    "正在刷新加载会话..."
                                } else {
                                    "刷新加载会话"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.refresh_rail_native_sessions_manual(cx);
                                })),
                        )
                        .child(
                            Button::new("rail-add-proj")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::FolderPlus)
                                .tooltip("导入根项目")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.close_all_modals();
                                    this.browse_root_project(cx);
                                    cx.notify();
                                })),
                        )
                        .when(arbiter_workspace::is_test_flavor(), |el| {
                            el.child(
                                Button::new("rail-import-standard")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Download)
                                    .tooltip("从正式版导入项目与工作空间")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_import_standard_modal(cx);
                                    })),
                            )
                        })
                        .child(
                            Button::new("rail-new-ws")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Plus)
                                .tooltip("新建工作区")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.close_all_modals();
                                    this.new_ws_spec_hub_branch_preset = None;
                                    this.show_new_workspace = true;
                                    cx.notify();
                                })),
                        ),
                ),
        );

    // Workspaces 滚动列表
    let mut tree = v_flex()
        .id("workspace-rail-scroll")
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
        .gap_2p5();

    for (idx, proj) in projects.iter().enumerate() {
        let workspaces = app.workspaces_for_project(proj.id);
        let badge_bg = tokens.project_accent(idx);
        let is_indexing = app.indexing_projects.contains(&proj.id);

        let pid_add = proj.id;
        let pid_menu = proj.id;
        let pid_self = proj.id;
        let proj_fold_key = format!("proj:{}", proj.id);
        let proj_collapsed = app.is_group_collapsed(&proj_fold_key);
        let proj_fold_key_click = proj_fold_key.clone();
        let proj_path_menu = proj.root_path.clone();
        let proj_name_menu = proj.name.clone();
        let proj_drag_name = proj.name.clone();
        let proj_tip = format!(
            "项目: {} ({})\n支持按住拖拽调整项目顺序",
            proj.name,
            proj.root_path.display()
        );
        let weak_proj = app_weak.clone();
        let drag_bg = theme.accent.opacity(0.8);
        let drag_border = theme.primary;

        let proj_menu_key = format!("proj:{}", proj.id);
        let proj_hover_key = proj_menu_key.clone();
        let is_proj_menu_open =
            app.rail_open_menu_key.as_deref() == Some(proj_menu_key.as_str());
        let is_proj_hovered =
            app.rail_hovered_row_key.as_deref() == Some(proj_menu_key.as_str());
        let show_proj_actions = is_proj_menu_open || is_proj_hovered;
        let weak_proj_open = weak_proj.clone();
        let mut group = v_flex().flex_shrink_0().gap_0p5().child(
            h_flex()
                .id(SharedString::from(format!("proj-row-{}", proj.id)))
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered {
                        if this.rail_hovered_row_key.as_deref() != Some(proj_hover_key.as_str()) {
                            this.rail_hovered_row_key = Some(proj_hover_key.clone());
                            cx.notify();
                        }
                    } else if this.rail_hovered_row_key.as_deref() == Some(proj_hover_key.as_str())
                    {
                        this.rail_hovered_row_key = None;
                        cx.notify();
                    }
                }))
                .px_1()
                .py_0p5()
                .gap_1()
                .items_center()
                .child(
                    h_flex()
                        .id(SharedString::from(format!("proj-fold-toggle-{}", proj.id)))
                        .flex_1()
                        .min_w(px(0.))
                        .py_0p5()
                        .px_1()
                        .gap_1p5()
                        .items_center()
                        .cursor_pointer()
                        .rounded(px(5.))
                        .hover(|s| s.bg(theme.accent))
                        .tooltip(move |window, cx| Tooltip::new(proj_tip.clone()).build(window, cx))
                        .on_drag(
                            DraggedProject {
                                id: pid_self,
                                name: proj_drag_name,
                            },
                            |drag, _, _, cx| {
                                cx.stop_propagation();
                                cx.new(|_| drag.clone())
                            },
                        )
                        .drag_over::<DraggedProject>(move |style, dragged, _, _| {
                            if dragged.id != pid_self {
                                style.bg(drag_bg).border_t_2().border_color(drag_border)
                            } else {
                                style
                            }
                        })
                        .on_drop(cx.listener(move |this, dragged: &DraggedProject, _, cx| {
                            this.reorder_project_in_rail(dragged.id, pid_self, cx);
                        }))
                        .drag_over::<DraggedWorkspace>(move |style, dragged, _, _| {
                            if dragged.project_id == pid_self {
                                style.bg(drag_bg)
                            } else {
                                style
                            }
                        })
                        .on_drop(cx.listener(move |this, dragged: &DraggedWorkspace, _, cx| {
                            if dragged.project_id == pid_self {
                                this.reorder_workspace_in_rail(
                                    pid_self,
                                    dragged.workspace_id,
                                    None,
                                    cx,
                                );
                            }
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_group_collapsed(proj_fold_key_click.clone(), cx);
                        }))
                        .child(
                            Icon::new(if proj_collapsed {
                                LucideIcon::ChevronRight
                            } else {
                                LucideIcon::ChevronDown
                            })
                            .size(px(12.))
                            .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .w(px(18.))
                                .h(px(18.))
                                .rounded(px(5.))
                                .bg(badge_bg.opacity(0.14))
                                .border_1()
                                .border_color(badge_bg.opacity(0.28))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(LucideIcon::FolderGit2)
                                        .size(px(11.))
                                        .text_color(badge_bg),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .truncate()
                                .child(proj.name.clone()),
                        ),
                )
                .when(is_indexing, |el| {
                    el.child(
                        div()
                            .px_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("索引中"),
                    )
                })
                .when(show_proj_actions, |el| {
                    el.child(
                        h_flex()
                            .id(SharedString::from(format!("proj-actions-{}", proj.id)))
                            .flex_shrink_0()
                            .gap_0p5()
                            .items_center()
                        .child(
                            Button::new(SharedString::from(format!("proj-new-ws-{}", proj.id)))
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Plus)
                                .tooltip("在此根项目下新建工作区 / 需求 Worktree")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_launch_spec_worktree_modal(
                                        pid_add,
                                        None,
                                        None,
                                        window,
                                        cx,
                                    );
                                })),
                        )
                        .when(proj.spec_hub.is_some(), |el| {
                            let pid_sync = pid_add;
                            el.child(
                                Button::new(SharedString::from(format!("proj-sync-spec-{}", proj.id)))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::RefreshCw)
                                    .tooltip("刷新待启动 OpenSpec 需求（含拉取远端未合并分支）与 Worktree 状态")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let _ = pid_sync;
                                        this.refresh_rail_spec_overview_with_fetch(true, cx);
                                    })),
                            )
                        })
                        .child(
                            Button::new(SharedString::from(format!("proj-menu-{}", proj.id)))
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Ellipsis)
                        .dropdown_menu(move |menu, _, _| {
                            let weak0 = weak_proj.clone();
                            let weak1 = weak_proj.clone();
                            let weak2 = weak_proj.clone();
                            let weak3 = weak_proj.clone();
                            let weak4 = weak_proj.clone();
                            let weak_spec = weak_proj.clone();
                            let p_open = proj_path_menu.clone();
                            let p_copy = proj_path_menu.display().to_string();
                            let p_name = proj_name_menu.clone();
                            let p_close_name = proj_name_menu.clone();
                            let weak_close = weak_proj.clone();

                            menu.item(
                                PopupMenuItem::new("协同与规范设置...")
                                    .icon(LucideIcon::Settings)
                                    .on_click(move |_, window, cx| {
                                        if let Some(ent) = weak_spec.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.open_project_spec_settings(
                                                    pid_menu, window, cx,
                                                );
                                            });
                                        }
                                    }),
                            )
                            .separator()
                            .item(
                                PopupMenuItem::new("重命名...")
                                    .icon(LucideIcon::Pencil)
                                    .on_click(move |_, window, cx| {
                                        if let Some(ent) = weak0.upgrade() {
                                            let target = RenameTarget::Project {
                                                id: pid_menu,
                                                current_name: p_name.clone(),
                                            };
                                            ent.update(cx, |this, cx| {
                                                this.open_rename_modal(target, window, cx);
                                            });
                                        }
                                    }),
                            )
                            .item(
                                PopupMenuItem::new("重新扫描子仓库与 Worktrees")
                                    .icon(LucideIcon::RefreshCw)
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = weak1.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.refresh_project_by_id(pid_menu, cx);
                                            });
                                        }
                                    }),
                            )
                            .item(
                                PopupMenuItem::new("在文件管理器中打开")
                                    .icon(LucideIcon::FolderOpen)
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = weak2.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.open_path_in_os(&p_open, cx);
                                            });
                                        }
                                    }),
                            )
                            .item(
                                PopupMenuItem::new("复制项目路径")
                                    .icon(LucideIcon::Copy)
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = weak3.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.copy_text_to_clipboard(
                                                    p_copy.clone(),
                                                    "项目路径",
                                                    cx,
                                                );
                                            });
                                        }
                                    }),
                            )
                            .item(
                                PopupMenuItem::new("一键关闭项目下打开的会话...")
                                    .icon(LucideIcon::X)
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = weak_close.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.open_rail_close_project_sessions(
                                                    pid_menu,
                                                    &p_close_name,
                                                    cx,
                                                );
                                            });
                                        }
                                    }),
                            )
                            .separator()
                            .item(
                                PopupMenuItem::new("从列表移除")
                                    .icon(LucideIcon::Trash)
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = weak4.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.remove_project_by_id(pid_menu, cx);
                                            });
                                        }
                                    }),
                            )
                        })
                        .on_open_change(move |open, _, cx| {
                            if let Some(ent) = weak_proj_open.upgrade() {
                                let key = proj_menu_key.clone();
                                let is_open = *open;
                                ent.update(cx, |this, cx| {
                                    if is_open {
                                        this.rail_open_menu_key = Some(key);
                                    } else if this.rail_open_menu_key.as_deref()
                                        == Some(key.as_str())
                                    {
                                        this.rail_open_menu_key = None;
                                    }
                                    cx.notify();
                                });
                            }
                        }),
                        ),
                    )
                }),
        );

        if !proj_collapsed {
            let mut ws_list = v_flex()
                .ml_2()
                .pl_1p5()
                .border_l_1()
                .border_color(theme.border.opacity(0.65))
                .gap_0p5();

            let virtual_workspaces: Vec<Workspace> = workspaces
                .iter()
                .filter(|w| !w.is_worktree())
                .cloned()
                .collect();
            let worktree_workspaces: Vec<Workspace> = workspaces
                .iter()
                .filter(|w| w.is_worktree())
                .cloned()
                .collect();
            ws_list = ws_list
                .child(render_rail_workspace_section(
                    app,
                    proj,
                    "工作空间",
                    &format!("rail-sec-ws:{}", proj.id),
                    &virtual_workspaces,
                    active_ws_id,
                    false,
                    &theme,
                    &tokens,
                    &app_weak,
                    cx,
                ))
                .child(render_rail_workspace_section(
                    app,
                    proj,
                    "Worktree",
                    &format!("rail-sec-wt:{}", proj.id),
                    &worktree_workspaces,
                    active_ws_id,
                    true,
                    &theme,
                    &tokens,
                    &app_weak,
                    cx,
                ));

            group = group.child(ws_list);
        }

        tree = tree.child(group);
    }

    if projects.is_empty() {
        tree = tree.child(
            v_flex()
                .p_3()
                .gap_2p5()
                .rounded(px(ui_tokens::RADIUS_LG))
                .bg(tokens.surface_elevated)
                .border_1()
                .border_color(tokens.border_subtle)
                .child(ui_tokens::empty_state_view(
                    LucideIcon::FolderGit2,
                    "开始使用 Arbiter",
                    "",
                    &theme,
                ))
                .child(
                    Button::new("empty-pick-dir")
                        .primary()
                        .with_size(Size::Small)
                        .icon(LucideIcon::FolderOpen)
                        .label("导入项目")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_all_modals();
                            this.browse_root_project(cx);
                            cx.notify();
                        })),
                )
                .when(arbiter_workspace::is_test_flavor(), |el| {
                    el.child(
                        Button::new("empty-import-standard")
                            .secondary()
                            .with_size(Size::Small)
                            .label("从正式版导入...")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_import_standard_modal(cx);
                            })),
                    )
                }),
        );
    }

    rail = rail.child(tree).child(render_global_footer(app, false, cx));

    let _ = RootProject::find_repo;
    rail
}

pub(crate) fn render_collapsed_workspace_rail(
    app: &ArbiterApp,
    cx: &mut Context<ArbiterApp>,
) -> impl IntoElement {
    let theme = cx.theme().clone();
    v_flex()
        .w(px(42.))
        .h_full()
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .bg(theme.sidebar)
        .border_r_1()
        .border_color(theme.border)
        .pt_2()
        .child(
            Button::new("mini-rail-expand")
                .ghost()
                .with_size(Size::XSmall)
                .icon(LucideIcon::PanelLeftOpen)
                .tooltip("展开工作区侧边栏 (⌘\\)")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar_collapsed = false;
                    cx.notify();
                })),
        )
        .child(render_global_footer(app, true, cx))
}

fn render_global_footer(
    app: &ArbiterApp,
    collapsed: bool,
    cx: &mut Context<ArbiterApp>,
) -> impl IntoElement {
    let theme = cx.theme().clone();
    let (_, lsp_error) = app.lsp_header_badge_summary();
    let update = app.updater_installed_app.is_some()
        || app.updater_download_progress.is_some()
        || app.updater_result.as_ref().is_some_and(|result| {
            result.as_ref().is_ok_and(|rel| {
                rel.has_update
                    && rel.blocked_reason.is_none()
                    && app.updater_config.dismissed_tag.as_deref() != Some(rel.latest_tag.as_str())
                    && app.updater_session_dismissed_tag.as_deref() != Some(rel.latest_tag.as_str())
            })
        });
    let pins = &app.app_prefs.rail_pinned_entries;
    let lsp_pinned = pins.contains(&RailPinnedEntry::Lsp);
    let active_pin = match app.active_global_view {
        Some(
            GlobalCanvasView::Library(_) | GlobalCanvasView::Settings(SettingsSection::Library),
        ) => Some(RailPinnedEntry::Library),
        Some(GlobalCanvasView::Usage | GlobalCanvasView::Settings(SettingsSection::Usage)) => {
            Some(RailPinnedEntry::Usage)
        }
        Some(
            GlobalCanvasView::Sessions | GlobalCanvasView::Settings(SettingsSection::Sessions),
        ) => Some(RailPinnedEntry::Sessions),
        Some(GlobalCanvasView::Settings(SettingsSection::Agents)) => Some(RailPinnedEntry::Agents),
        Some(GlobalCanvasView::Settings(SettingsSection::Lsp)) => Some(RailPinnedEntry::Lsp),
        _ => None,
    };
    let active_pin = active_pin.filter(|pin| pins.contains(pin));
    let settings_active = active_pin.is_none()
        && matches!(app.active_global_view, Some(GlobalCanvasView::Settings(_)));
    let footer = if collapsed { v_flex() } else { h_flex() };
    footer
        .w_full()
        .flex_shrink_0()
        .border_t_1()
        .border_color(theme.border)
        .p_1()
        .gap_1()
        .children(
            std::iter::once(None)
                .chain(pins.iter().copied().map(Some))
                .map(|pin| {
                    let (icon, target) = match pin {
                        None => (
                            LucideIcon::Settings,
                            GlobalCanvasView::Settings(SettingsSection::General),
                        ),
                        Some(RailPinnedEntry::Library) => (
                            LucideIcon::Library,
                            GlobalCanvasView::Library(
                                app.current_library_tab().unwrap_or(LibraryTab::Instructions),
                            ),
                        ),
                        Some(RailPinnedEntry::Usage) => {
                            (LucideIcon::ChartColumn, GlobalCanvasView::Usage)
                        }
                        Some(RailPinnedEntry::Agents) => (
                            LucideIcon::Bot,
                            GlobalCanvasView::Settings(SettingsSection::Agents),
                        ),
                        Some(RailPinnedEntry::Lsp) => (
                            LucideIcon::Code,
                            GlobalCanvasView::Settings(SettingsSection::Lsp),
                        ),
                        Some(RailPinnedEntry::Sessions) => {
                            (LucideIcon::SquareTerminal, GlobalCanvasView::Sessions)
                        }
                    };
                    let index = pin.map_or(0, |entry| entry as usize + 1);
                    let active = pin.map_or(settings_active, |entry| active_pin == Some(entry));
                    let label = pin.map_or("设置", RailPinnedEntry::label);
                    h_flex()
                        .id(("rail-global-entry", index))
                        .relative()
                        .h(px(30.))
                        .min_w(px(0.))
                        .when(collapsed, |el| el.w_full())
                        .when(!collapsed, |el| el.flex_1())
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .cursor_pointer()
                        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                        .hover(|el| el.bg(theme.accent))
                        .when(active, |el| el.bg(theme.accent))
                        .child(Icon::new(icon).size(px(16.)).text_color(if active {
                            theme.accent_foreground
                        } else {
                            theme.muted_foreground
                        }))
                        .when(
                            lsp_error
                                && (pin == Some(RailPinnedEntry::Lsp)
                                    || (pin.is_none() && !lsp_pinned)),
                            |el| {
                                el.child(
                                    h_flex()
                                        .id("rail-lsp-error-dot")
                                        .absolute()
                                        .bottom(px(1.))
                                        .right(px(1.))
                                        .size(px(11.))
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            div()
                                                .size(px(6.))
                                                .rounded_full()
                                                .bg(ui_tokens::semantic_danger(&theme)),
                                        )
                                        .tooltip(|window, cx| {
                                            Tooltip::new("LSP 运行异常 · 点击管理")
                                                .build(window, cx)
                                        })
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.lsp_settings_tab = LspSettingsTab::Diagnostics;
                                            this.open_settings_section(
                                                SettingsSection::Lsp,
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                            },
                        )
                        .when(pin.is_none() && update, |el| {
                            el.child(
                                h_flex()
                                    .id("rail-app-update-dot")
                                    .absolute()
                                    .top(px(1.))
                                    .right(px(1.))
                                    .size(px(11.))
                                    .items_center()
                                    .justify_center()
                                    .child(div().size(px(6.)).rounded_full().bg(theme.primary))
                                    .tooltip(|window, cx| {
                                        Tooltip::new("应用更新 · 点击查看").build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.open_settings_section(
                                            SettingsSection::AboutAndUpdates,
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let GlobalCanvasView::Settings(section) = target {
                                this.open_settings_section(section, window, cx);
                            } else {
                                this.open_global_canvas(target.clone(), window, cx);
                            }
                        }))
                }),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_rail_workspace_section(
    app: &ArbiterApp,
    proj: &RootProject,
    title: &str,
    fold_key: &str,
    workspaces: &[Workspace],
    active_ws_id: Option<uuid::Uuid>,
    show_spec_pool_menu: bool,
    theme: &gpui_kit::component::Theme,
    tokens: &ui_tokens::UiTokens,
    app_weak: &WeakEntity<ArbiterApp>,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let collapsed = app.is_group_collapsed(fold_key);
    let fold_click = fold_key.to_string();
    let count = workspaces.len();
    let pid = proj.id;
    let pending_cnt = app
        .rail_pending_changes
        .get(&pid)
        .map(|l| l.len())
        .unwrap_or(0);
    let pool_label = if pending_cnt > 0 {
        format!("打开需求库 ({pending_cnt})")
    } else {
        "打开需求库".to_string()
    };
    let weak_menu = app_weak.clone();

    let mut sec = v_flex().mt_0p5().gap_0p5().child(
        h_flex()
            .id(SharedString::from(fold_key.to_string()))
            .px_1p5()
            .py(px(2.))
            .gap_1()
            .items_center()
            .justify_between()
            .cursor_pointer()
            .rounded(px(4.))
            .hover(|s| s.bg(tokens.row_hover))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_group_collapsed(fold_click.clone(), cx);
            }))
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        Icon::new(if collapsed || workspaces.is_empty() {
                            LucideIcon::ChevronRight
                        } else {
                            LucideIcon::ChevronDown
                        })
                        .size(px(10.))
                        .text_color(theme.muted_foreground.opacity(0.75)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted_foreground)
                            .child(title.to_string()),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_1()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground.opacity(0.75))
                            .child(format!("{count}")),
                    )
                    .when(show_spec_pool_menu, |el| {
                        let pool_lbl = pool_label.clone();
                        let w = weak_menu.clone();
                        el.child(
                            div()
                                .id(SharedString::from(format!("rail-wt-menu-wrap-{pid}")))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(|_, _, cx| cx.stop_propagation())
                                .child(
                                    Button::new(SharedString::from(format!("rail-wt-menu-{pid}")))
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::Ellipsis)
                                        .tooltip("打开需求库 / Worktree 菜单")
                                        .dropdown_menu(move |menu, _, _| {
                                            let w_pool = w.clone();
                                            let lbl = pool_lbl.clone();
                                            menu.item(
                                                PopupMenuItem::new(lbl)
                                                    .icon(LucideIcon::BookOpen)
                                                    .on_click(move |_, window, cx| {
                                                        if let Some(ent) = w_pool.upgrade() {
                                                            ent.update(cx, |this, cx| {
                                                                this.open_pending_specs_modal(
                                                                    pid, window, cx,
                                                                );
                                                            });
                                                        }
                                                    }),
                                            )
                                        }),
                                ),
                        )
                    }),
            ),
    );
    if !collapsed {
        for ws in workspaces {
            sec = sec.child(render_workspace_block(
                app,
                proj,
                ws.clone(),
                active_ws_id,
                theme,
                tokens,
                app_weak,
                cx,
            ));
        }
    }
    sec.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_workspace_block(
    app: &ArbiterApp,
    proj: &RootProject,
    ws: Workspace,
    active_ws_id: Option<uuid::Uuid>,
    theme: &gpui_kit::component::Theme,
    tokens: &ui_tokens::UiTokens,
    app_weak: &WeakEntity<ArbiterApp>,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let is_active = active_ws_id == Some(ws.id);
    let agg_state = app.hub.workspace_aggregated_state(ws.id);
    let active_dot_color: Option<Hsla> = match agg_state {
        WorkspaceAggregatedState::WaitingApproval => Some(tokens.warning.fg),
        WorkspaceAggregatedState::Busy => Some(tokens.success.fg),
        WorkspaceAggregatedState::Idle => Some(tokens.info.fg),
        WorkspaceAggregatedState::None => None,
    };
    let is_wt = ws.is_worktree();
    let is_virtual = matches!(ws.kind, WorkspaceKind::Virtual);
    let is_default = ws.is_default_virtual();
    let (ws_kind_icon, ws_kind_color) = if is_virtual {
        (LucideIcon::Layers, ui_tokens::semantic_purple(theme))
    } else if is_wt {
        (LucideIcon::GitBranch, ui_tokens::semantic_info(theme))
    } else {
        (LucideIcon::FolderCode, ui_tokens::semantic_info(theme))
    };

    let pid = proj.id;
    let wid = ws.id;
    let eff_dir = ws.effective_dir(proj).to_path_buf();
    let ws_full_tip = if is_default {
        format!(
            "{}（内置默认虚拟空间 · 置顶不可删除 · 共享根目录 {}）",
            ws.name,
            eff_dir.display()
        )
    } else if is_virtual {
        format!(
            "{}（虚拟工作空间 · 共享根目录 {}）",
            ws.name,
            eff_dir.display()
        )
    } else {
        format!(
            "{}（真实工作空间 · 独立路径 {}）",
            ws.name,
            eff_dir.display()
        )
    };
    let ws_drag_name = ws.name.clone();
    let ws_rename_name = ws.name.clone();
    let ws_close_name = ws.name.clone();
    let ws_prompt_menu = ws.system_prompt.clone();
    let weak_ws = app_weak.clone();
    let ws_drag_bg = theme.accent.opacity(0.8);
    let ws_drag_border = theme.primary;

    let sessions_expanded = app.is_ws_sessions_expanded(ws.id);
    let rail_sessions = app.cached_rail_sessions_for_workspace(ws.id).to_vec();
    let session_cnt = rail_sessions.len();
    let is_multi_ws = app.rail_multiselect_ws == Some(ws.id);
    let has_badges = session_cnt > 0;
    // 实时打开中会话数（仅 hub 实时终端，绝不含未恢复工作区 saved_terminals 快照）
    let open_live_cnt = app.hub.workspace_terminals(ws.id).len();

    let ws_menu_key = format!("ws:{}", ws.id);
    let ws_hover_key = ws_menu_key.clone();
    let is_ws_menu_open = app.rail_open_menu_key.as_deref() == Some(ws_menu_key.as_str());
    let is_ws_hovered = app.rail_hovered_row_key.as_deref() == Some(ws_menu_key.as_str());
    let show_ws_actions = is_active || is_multi_ws || is_ws_menu_open || is_ws_hovered;
    let hide_ws_badges = is_ws_menu_open || (!is_active && !is_multi_ws && is_ws_hovered);
    let weak_ws_open = weak_ws.clone();
    let row_active = tokens.row_active;
    let row_hover = tokens.row_hover;
    let theme_accent = theme.accent;
    let mut ws_block = v_flex().flex_shrink_0().gap_0p5().child(
        h_flex()
            .id(SharedString::from(format!("ws-item-{}", ws.id)))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    if this.rail_hovered_row_key.as_deref() != Some(ws_hover_key.as_str()) {
                        this.rail_hovered_row_key = Some(ws_hover_key.clone());
                        cx.notify();
                    }
                } else if this.rail_hovered_row_key.as_deref() == Some(ws_hover_key.as_str()) {
                    this.rail_hovered_row_key = None;
                    cx.notify();
                }
            }))
            .h(px(ui_tokens::RAIL_ROW_H))
            .flex_shrink_0()
            .pl_1p5()
            .pr_1()
            .gap_1()
            .items_center()
            .rounded(px(ui_tokens::RADIUS_MD))
            .cursor_pointer()
            .bg(if is_active {
                row_active
            } else {
                theme.transparent
            })
            .hover(move |s| {
                if is_active {
                    s.bg(row_active)
                } else {
                    s.bg(row_hover)
                }
            })
            .when(!is_default, |el| {
                el.on_drag(
                    DraggedWorkspace {
                        project_id: pid,
                        workspace_id: wid,
                        name: ws_drag_name,
                        is_worktree: is_wt,
                    },
                    |drag, _, _, cx| {
                        cx.stop_propagation();
                        cx.new(|_| drag.clone())
                    },
                )
            })
            .drag_over::<DraggedWorkspace>(move |style, dragged, _, _| {
                if !is_default
                    && dragged.project_id == pid
                    && dragged.workspace_id != wid
                    && dragged.is_worktree == is_wt
                {
                    style
                        .bg(ws_drag_bg)
                        .border_t_2()
                        .border_color(ws_drag_border)
                } else {
                    style
                }
            })
            .on_drop(cx.listener(move |this, dragged: &DraggedWorkspace, _, cx| {
                if dragged.project_id == pid && dragged.is_worktree == is_wt {
                    this.reorder_workspace_in_rail(pid, dragged.workspace_id, Some(wid), cx);
                }
            }))
            .drag_over::<DraggedSession>(move |style, dragged, _, _| {
                if is_virtual && dragged.entry.project_id == pid && dragged.entry.ws_id != wid {
                    style.bg(ws_drag_bg).border_1().border_color(ws_drag_border)
                } else {
                    style
                }
            })
            .on_drop(cx.listener(move |this, dragged: &DraggedSession, _, cx| {
                if is_virtual && dragged.entry.project_id == pid && dragged.entry.ws_id != wid {
                    this.move_rail_session_to_workspace(dragged.entry.clone(), wid, cx);
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.select_workspace(pid, wid, cx);
            }))
            .child(if session_cnt > 0 {
                div()
                    .id(SharedString::from(format!("ws-sess-fold-{}", ws.id)))
                    .w(px(14.))
                    .h(px(16.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(3.))
                    .hover(move |s| s.bg(theme_accent))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_ws_sessions_expanded(wid, cx);
                    }))
                    .child(
                        Icon::new(if sessions_expanded {
                            LucideIcon::ChevronDown
                        } else {
                            LucideIcon::ChevronRight
                        })
                        .size(px(11.))
                        .text_color(theme.muted_foreground),
                    )
                    .into_any_element()
            } else {
                div()
                    .w(px(14.))
                    .h(px(16.))
                    .flex_shrink_0()
                    .into_any_element()
            })
            .child(
                Icon::new(ws_kind_icon)
                    .size(px(12.))
                    .text_color(if is_active {
                        theme.primary
                    } else {
                        ws_kind_color
                    }),
            )
            .when_some(active_dot_color, |el, dot_color| {
                el.child(
                    div()
                        .w(px(5.))
                        .h(px(5.))
                        .rounded_full()
                        .bg(dot_color)
                        .flex_shrink_0(),
                )
            })
            .child(
                div()
                    .id(SharedString::from(format!("ws-name-{}", ws.id)))
                    .flex_1()
                    .min_w(px(0.))
                    .text_xs()
                    .font_weight(if is_active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if is_active {
                        theme.primary
                    } else {
                        theme.foreground
                    })
                    .truncate()
                    .tooltip(move |window, cx| {
                        Tooltip::new(ws_full_tip.clone()).build(window, cx)
                    })
                    .child(ws.name.clone()),
            )
            .when(has_badges && !hide_ws_badges, |el| {
                el.child(
                    h_flex()
                        .id(SharedString::from(format!("ws-badges-{}", ws.id)))
                        .gap_1()
                        .items_center()
                        .flex_shrink_0()
                        .when(session_cnt > 0, |b| {
                            b.child(
                                div()
                                    .flex_shrink_0()
                                    .px_1()
                                    .rounded(px(4.))
                                    .bg(theme.muted)
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("{session_cnt}")),
                            )
                        }),
                )
            })
            .when(show_ws_actions, |el| {
                el.child(
                    h_flex()
                        .id(SharedString::from(format!("ws-actions-{}", ws.id)))
                        .gap_0p5()
                        .items_center()
                        .flex_shrink_0()
                    .child(
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                Button::new(SharedString::from(format!("ws-new-sess-{}", ws.id)))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Plus)
                                    .tooltip("在此工作空间新建默认 Agent 会话")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if this.active_workspace_id != Some(wid) {
                                            this.select_workspace(pid, wid, cx);
                                        }
                                        this.rail_sessions_expanded.insert(wid, true);
                                        this.spawn_terminal_auto(None, window, cx);
                                    })),
                            ),
                    )
                    .when(open_live_cnt > 0, |el| {
                        el.child(
                            div()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "ws-close-sessions-{}",
                                        ws.id
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::X)
                                    .tooltip("一键关闭此工作空间打开中的会话")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.open_rail_close_workspace_sessions(
                                            wid,
                                            &ws_close_name,
                                            cx,
                                        );
                                    })),
                                ),
                        )
                    })
                    .child(
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                Button::new(SharedString::from(format!("ws-menu-{}", ws.id)))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Ellipsis)
                                    .dropdown_menu(move |mut menu, _, _| {
                                        let dir_open = eff_dir.clone();
                                        let dir_copy = eff_dir.display().to_string();
                                        let ws_name_menu = ws_rename_name.clone();
                                        let ws_close_menu = ws_rename_name.clone();
                                        let ws_prompt_cur = ws_prompt_menu.clone();
                                        let weak0 = weak_ws.clone();
                                        let weak1 = weak_ws.clone();
                                        let weak2 = weak_ws.clone();
                                        let weak3 = weak_ws.clone();
                                        let weak4 = weak_ws.clone();
                                        let weak_close = weak_ws.clone();

                                        menu = menu
                                            .item(
                                                PopupMenuItem::new(if is_default {
                                                    "编辑提示词..."
                                                } else {
                                                    "名称与提示词..."
                                                })
                                                .icon(LucideIcon::Pencil)
                                                .on_click(move |_, window, cx| {
                                                    if let Some(ent) = weak0.upgrade() {
                                                        let target = RenameTarget::Workspace {
                                                            id: wid,
                                                            current_name: ws_name_menu.clone(),
                                                            current_prompt: ws_prompt_cur.clone(),
                                                        };
                                                        ent.update(cx, |this, cx| {
                                                            this.open_rename_modal(
                                                                target, window, cx,
                                                            );
                                                        });
                                                    }
                                                }),
                                            )
                                            .item(
                                                PopupMenuItem::new("在文件管理器中打开")
                                                    .icon(LucideIcon::FolderOpen)
                                                    .on_click(move |_, _, cx| {
                                                        if let Some(ent) = weak1.upgrade() {
                                                            ent.update(cx, |this, cx| {
                                                                this.open_path_in_os(
                                                                    &dir_open, cx,
                                                                );
                                                            });
                                                        }
                                                    }),
                                            );

                                        let weak_multi = weak_ws.clone();
                                        let weak_refresh = weak_ws.clone();
                                        menu = menu
                                            .item(
                                                PopupMenuItem::new("刷新加载会话")
                                                    .icon(LucideIcon::RefreshCw)
                                                    .on_click(move |_, _, cx| {
                                                        if let Some(ent) = weak_refresh.upgrade() {
                                                            ent.update(cx, |this, cx| {
                                                                this.refresh_rail_native_sessions_manual(cx);
                                                            });
                                                        }
                                                    }),
                                            )
                                            .item(
                                                PopupMenuItem::new("一键关闭会话...")
                                                    .icon(LucideIcon::X)
                                                    .disabled(open_live_cnt == 0)
                                                    .on_click(move |_, _, cx| {
                                                        if let Some(ent) = weak_close.upgrade() {
                                                            ent.update(cx, |this, cx| {
                                                                this.open_rail_close_workspace_sessions(
                                                                    wid,
                                                                    &ws_close_menu,
                                                                    cx,
                                                                );
                                                            });
                                                        }
                                                    }),
                                            )
                                            .item(
                                                PopupMenuItem::new(if is_multi_ws {
                                                    "退出会话多选模式"
                                                } else {
                                                    "多选 / 批量删除会话..."
                                                })
                                                .icon(LucideIcon::ListChecks)
                                                .on_click(move |_, _, cx| {
                                                    if let Some(ent) = weak_multi.upgrade() {
                                                        ent.update(cx, |this, cx| {
                                                            this.toggle_rail_multiselect_mode(
                                                                wid, None, cx,
                                                            );
                                                        });
                                                    }
                                                }),
                                            )
                                            .item(
                                                PopupMenuItem::new("复制工作区路径")
                                                    .icon(LucideIcon::Copy)
                                                    .on_click(move |_, _, cx| {
                                                        if let Some(ent) = weak2.upgrade() {
                                                            ent.update(cx, |this, cx| {
                                                                this.copy_text_to_clipboard(
                                                                    dir_copy.clone(),
                                                                    "工作区路径",
                                                                    cx,
                                                                );
                                                            });
                                                        }
                                                    }),
                                            );

                                        if !is_default {
                                            menu = menu.separator().item(
                                                PopupMenuItem::new("删除工作区")
                                                    .icon(LucideIcon::Trash)
                                                    .on_click(move |_, _, cx| {
                                                        if let Some(ent) = weak3.upgrade() {
                                                            ent.update(cx, |this, cx| {
                                                                this.delete_workspace_by_id(
                                                                    pid, wid, false, cx,
                                                                );
                                                            });
                                                        }
                                                    }),
                                            );
                                        }

                                        if is_wt {
                                            menu = menu.item(
                                                PopupMenuItem::new("强制清理 Worktree")
                                                    .icon(LucideIcon::TriangleAlert)
                                                    .on_click(move |_, _, cx| {
                                                        if let Some(ent) = weak4.upgrade() {
                                                            ent.update(cx, |this, cx| {
                                                                this.delete_workspace_by_id(
                                                                    pid, wid, true, cx,
                                                                );
                                                            });
                                                        }
                                                    }),
                                            );
                                        }

                                        menu
                                    })
                                    .on_open_change(move |open, _, cx| {
                                        if let Some(ent) = weak_ws_open.upgrade() {
                                            let key = ws_menu_key.clone();
                                            let is_open = *open;
                                            ent.update(cx, |this, cx| {
                                                if is_open {
                                                    this.rail_open_menu_key = Some(key);
                                                } else if this.rail_open_menu_key.as_deref()
                                                    == Some(key.as_str())
                                                {
                                                    this.rail_open_menu_key = None;
                                                }
                                                cx.notify();
                                            });
                                        }
                                    }),
                            ),
                    ),
                )
            }),
    );

    // 第三级：当前工作空间下的会话列表（按 Agent 差异化图标区分；支持多选与批量删除）
    if sessions_expanded && !rail_sessions.is_empty() {
        let mut sess_col = v_flex()
            .ml_3()
            .pl_1p5()
            .border_l_1()
            .border_color(theme.border.opacity(0.45))
            .gap(px(1.));

        if is_multi_ws {
            let selected_cnt = rail_sessions
                .iter()
                .filter(|e| app.rail_selected_keys.contains(&e.selection_key()))
                .count();
            let all_selected = selected_cnt == rail_sessions.len() && selected_cnt > 0;
            sess_col = sess_col.child(
                h_flex()
                    .h(px(26.))
                    .px_1p5()
                    .mb_0p5()
                    .gap_1()
                    .items_center()
                    .justify_between()
                    .rounded(px(6.))
                    .bg(theme.secondary.opacity(0.75))
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(
                                Button::new(SharedString::from(format!(
                                    "rail-multi-all-{}",
                                    ws.id
                                )))
                                .ghost()
                                .with_size(Size::XSmall)
                                .label(if all_selected { "全不选" } else { "全选" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_select_all_rail_sessions(wid, cx);
                                })),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("{selected_cnt}/{session_cnt}")),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(
                                Button::new(SharedString::from(format!(
                                    "rail-multi-del-{}",
                                    ws.id
                                )))
                                .danger()
                                .with_size(Size::XSmall)
                                .label(format!("删除({selected_cnt})"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.request_batch_delete_rail_sessions(wid, cx);
                                })),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "rail-multi-done-{}",
                                    ws.id
                                )))
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("完成")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.exit_rail_multiselect(cx);
                                })),
                            ),
                    ),
            );
        }

        let default_limit = crate::state::RAIL_SESSIONS_DEFAULT_LIMIT;
        let show_all = app.rail_sessions_show_all.contains(&ws.id);
        let visible_cnt = if show_all {
            session_cnt
        } else {
            session_cnt.min(default_limit)
        };
        for (s_idx, entry) in rail_sessions.into_iter().take(visible_cnt).enumerate() {
            sess_col = sess_col.child(render_rail_session_row(
                app, s_idx, entry, theme, app_weak, cx,
            ));
        }
        if session_cnt > default_limit {
            let btn_label = if show_all {
                "收起".to_string()
            } else {
                format!("展开全部 (+{})", session_cnt - default_limit)
            };
            sess_col = sess_col.child(
                div().pt_0p5().child(
                    Button::new(SharedString::from(format!("rail-sess-more-{}", ws.id)))
                        .ghost()
                        .with_size(Size::XSmall)
                        .label(btn_label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_rail_sessions_show_all(wid, cx);
                        })),
                ),
            );
        }
        ws_block = ws_block.child(sess_col);
    }

    ws_block.into_any_element()
}

fn render_rail_session_row(
    app: &ArbiterApp,
    idx: usize,
    entry: RailSessionEntry,
    theme: &gpui_kit::component::Theme,
    app_weak: &WeakEntity<ArbiterApp>,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let is_active_term = app.active_workspace_id == Some(entry.ws_id)
        && entry
            .live_agent_name
            .as_deref()
            .is_some_and(|n| app.active_terminal.as_deref() == Some(n));
    let (agent_icon, agent_color) = ui_tokens::provider_icon_and_color(&entry.provider_id, theme);
    let live_dot_color: Option<Hsla> = entry
        .live_state
        .map(|st| ui_tokens::agent_state_color(st, theme));
    let tip = if let Some(agent_name) = entry.live_agent_name.as_deref() {
        let model_seg = entry
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(|m| format!(" · {m}"))
            .unwrap_or_default();
        let header = format!(
            "{} (@{agent_name} · {}{model_seg})",
            entry.title, entry.provider_name
        );
        let phase_seg = phase_tag_display_label(entry.phase_tag.as_deref())
            .map(|label| format!(" · 阶段: {label}"))
            .unwrap_or_default();
        match (&entry.session_id, &entry.live_state) {
            (Some(sid), Some(st)) => format!(
                "{header}\n状态: {st:?}{phase_seg} · 会话 {sid}\n单击定位或重连 · 双击改名 · 可拖拽移动到其他虚拟空间"
            ),
            (None, Some(st)) => format!(
                "{header}\n状态: {st:?}{phase_seg}\n单击聚焦终端 · 双击改名 · 可拖拽移动到其他虚拟空间"
            ),
            _ => format!("{header}\n单击聚焦终端 · 双击改名 · 可拖拽移动到其他虚拟空间"),
        }
    } else {
        match &entry.session_id {
            Some(sid) => format!(
                "{} · {} · 会话 {}\n单击一键恢复打开终端 · 双击改名 · 可拖拽移动到其他虚拟空间",
                entry.provider_name, entry.title, sid
            ),
            None => format!(
                "{} · {}\n单击聚焦终端 · 双击改名 · 可拖拽移动到其他虚拟空间",
                entry.provider_name, entry.title
            ),
        }
    };

    let entry_key = entry.selection_key();
    let multi_mode = app.rail_multiselect_ws == Some(entry.ws_id);
    let is_selected = multi_mode && app.rail_selected_keys.contains(&entry_key);
    let entry_click = entry.clone();
    let entry_drag = entry.clone();
    let entry_menu = entry.clone();
    let weak_menu = app_weak.clone();
    let is_ai = entry.provider_id != "shell";

    let tokens = ui_tokens::UiTokens::from_theme(theme);
    let sess_menu_key = format!("sess:{}:{idx}", entry.ws_id);
    let sess_hover_key = sess_menu_key.clone();
    let is_sess_menu_open = app.rail_open_menu_key.as_deref() == Some(sess_menu_key.as_str());
    let is_sess_hovered = app.rail_hovered_row_key.as_deref() == Some(sess_menu_key.as_str());
    let show_sess_actions = is_sess_menu_open || is_sess_hovered;
    let live_online_agent = entry
        .live_agent_name
        .as_deref()
        .filter(|_| entry.live_state.is_some_and(|st| st != AgentState::Exited))
        .map(str::to_string);
    let weak_sess_open = weak_menu.clone();
    h_flex()
        .id(SharedString::from(format!(
            "rail-sess-{}-{idx}",
            entry.ws_id
        )))
        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
            if *hovered {
                if this.rail_hovered_row_key.as_deref() != Some(sess_hover_key.as_str()) {
                    this.rail_hovered_row_key = Some(sess_hover_key.clone());
                    cx.notify();
                }
            } else if this.rail_hovered_row_key.as_deref() == Some(sess_hover_key.as_str()) {
                this.rail_hovered_row_key = None;
                cx.notify();
            }
        }))
        .h(px(26.))
        .relative()
        .flex_shrink_0()
        .pl_1p5()
        .pr_0p5()
        .gap_1p5()
        .items_center()
        .rounded(px(ui_tokens::RADIUS_MD))
        .cursor_pointer()
        .on_drag(DraggedSession { entry: entry_drag }, |drag, _, _, cx| {
            cx.stop_propagation();
            cx.new(|_| drag.clone())
        })
        .bg(if is_selected || is_active_term {
            tokens.row_active
        } else {
            theme.transparent
        })
        .hover(|s| {
            if is_selected || is_active_term {
                s.bg(tokens.row_active)
            } else {
                s.bg(tokens.row_hover)
            }
        })
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
            this.handle_rail_session_click(
                &entry_click,
                idx,
                ev.modifiers(),
                ev.click_count(),
                window,
                cx,
            );
        }))
        .when(multi_mode, |el| {
            el.child(
                div()
                    .w(px(14.))
                    .h(px(14.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if is_selected {
                        theme.primary
                    } else {
                        theme.muted_foreground.opacity(0.45)
                    })
                    .bg(if is_selected {
                        theme.primary
                    } else {
                        theme.transparent
                    })
                    .when(is_selected, |c| {
                        c.child(
                            Icon::new(LucideIcon::Check)
                                .size(px(10.))
                                .text_color(theme.primary_foreground),
                        )
                    }),
            )
        })
        .child(
            div()
                .w(px(16.))
                .h(px(16.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .bg(agent_color.opacity(0.14))
                .child(agent_icon.size(px(10.)).text_color(agent_color)),
        )
        .when_some(live_dot_color, |el, dot| {
            el.child(
                div()
                    .w(px(5.))
                    .h(px(5.))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(dot),
            )
        })
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .text_xs()
                .font_weight(if is_active_term || entry.live_agent_name.is_some() {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if is_active_term {
                    theme.primary
                } else if entry.live_agent_name.is_some() {
                    theme.foreground
                } else {
                    theme.muted_foreground
                })
                .truncate()
                .child(entry.title.clone()),
        )
        .when(!show_sess_actions, |el| {
            el.when_some(live_online_agent, |el, agent_name| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .px_1()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.muted_foreground.opacity(0.8))
                        .child(format!("@{agent_name}")),
                )
            })
        })
        .when(show_sess_actions, |el| {
            el.child(
                div()
                    .id(SharedString::from(format!(
                        "rail-sess-actions-{}-{idx}",
                        entry.ws_id
                    )))
                    .flex_shrink_0()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Button::new(SharedString::from(format!(
                        "rail-sess-menu-{}-{idx}",
                        entry.ws_id
                    )))
                    .ghost()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::Ellipsis)
                    .dropdown_menu(move |mut menu, _, _| {
                        let e_open = entry_menu.clone();
                        let e_ren = entry_menu.clone();
                        let e_sid = entry_menu.clone();
                        let e_cmd = entry_menu.clone();
                        let e_del = entry_menu.clone();
                        let e_multi_ws = entry_menu.ws_id;
                        let e_multi_key = entry_menu.selection_key();
                        let w0 = weak_menu.clone();
                        let w1 = weak_menu.clone();
                        let w2 = weak_menu.clone();
                        let w3 = weak_menu.clone();
                        let w4 = weak_menu.clone();
                        let w5 = weak_menu.clone();

                        menu = menu
                            .item(
                                PopupMenuItem::new(if entry_menu.live_agent_name.is_some() {
                                    "定位 / 切换到此终端"
                                } else {
                                    "在工作区恢复打开"
                                })
                                .icon(LucideIcon::Play)
                                .on_click(move |_, window, cx| {
                                    if let Some(ent) = w0.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.open_or_focus_rail_session(&e_open, window, cx);
                                        });
                                    }
                                }),
                            )
                            .item(
                                PopupMenuItem::new("修改会话名称...")
                                    .icon(LucideIcon::Pencil)
                                    .on_click(move |_, window, cx| {
                                        if let Some(ent) = w1.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.open_rename_rail_session(&e_ren, window, cx);
                                            });
                                        }
                                    }),
                            );

                        if is_ai {
                            menu = menu.item(
                                PopupMenuItem::new("复制会话 ID")
                                    .icon(LucideIcon::Copy)
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = w2.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.copy_rail_session_id(&e_sid, cx);
                                            });
                                        }
                                    }),
                            );
                        }

                        menu = menu
                            .item(
                                PopupMenuItem::new("复制终端一键打开命令")
                                    .icon(LucideIcon::Terminal)
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = w3.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.copy_rail_session_resume_cmd(&e_cmd, cx);
                                            });
                                        }
                                    }),
                            )
                            .separator()
                            .item(
                                PopupMenuItem::new("多选 / 批量删除...")
                                    .icon(LucideIcon::ListChecks)
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = w5.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.toggle_rail_multiselect_mode(
                                                    e_multi_ws,
                                                    Some(e_multi_key.clone()),
                                                    cx,
                                                );
                                            });
                                        }
                                    }),
                            )
                            .item(
                                PopupMenuItem::new("删除会话...")
                                    .icon(LucideIcon::Trash)
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = w4.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.request_delete_rail_session(e_del.clone(), cx);
                                            });
                                        }
                                    }),
                            );
                        menu
                    })
                    .on_open_change(move |open, _, cx| {
                        if let Some(ent) = weak_sess_open.upgrade() {
                            let key = sess_menu_key.clone();
                            let is_open = *open;
                            ent.update(cx, |this, cx| {
                                if is_open {
                                    this.rail_open_menu_key = Some(key);
                                } else if this.rail_open_menu_key.as_deref()
                                    == Some(key.as_str())
                                {
                                    this.rail_open_menu_key = None;
                                }
                                cx.notify();
                            });
                        }
                    }),
                ),
            )
        })
        .children(entry.progress.filter(|progress| progress.state != arbiter_swarm::terminal::ProgressState::Hidden)
            .map(|progress| {
                use arbiter_swarm::terminal::ProgressState;
                let color = match progress.state {
                    ProgressState::Error => theme.danger,
                    ProgressState::Paused => ui_tokens::semantic_warning(theme),
                    _ => theme.primary,
                };
                let fraction = if progress.state == ProgressState::Indeterminate { 0.3 } else { f32::from(progress.percent) / 100. };
                div().absolute().bottom_0().left_1().right_1().h(px(1.5))
                    .child(div().w(gpui::relative(fraction)).h_full().bg(color))
            }))
        .into_any_element()
}
