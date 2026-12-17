use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use arbiter_workspace::{WorkspaceId, WorkspaceKind};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, Input};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::text::{FrontmatterPlugin, TextView, TextViewStyle};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::diff_view::{render_changes_subview, render_history_subview};
use crate::state::{
    ArbiterApp, CodeSubMode, CodeTerminalMode, DocPreviewKind, DocViewMode, HistoryRepoOption,
    InlineCreateState, MainTab, OpenFileKind, RenameTarget, canonical_or_normalized_path,
    doc_preview_kind, resolve_copy_path_options,
};
use crate::ui_tokens;
use crate::updater::format_bytes_human;

#[cfg(target_os = "macos")]
pub(crate) const COPY_PATH_SHORTCUT_HINT: &str = "⇧⌘C";
#[cfg(not(target_os = "macos"))]
pub(crate) const COPY_PATH_SHORTCUT_HINT: &str = "Ctrl+Shift+C";

/// 为右键上下文菜单或下拉菜单挂载统一的「复制路径/引用 ▸」二级子菜单
pub(crate) fn append_copy_path_submenu(
    menu: PopupMenu,
    path: PathBuf,
    is_dir: bool,
    explicit_repo_root: Option<PathBuf>,
    app_weak: WeakEntity<ArbiterApp>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let options = app_weak
        .upgrade()
        .map(|ent| {
            ent.read(cx)
                .resolve_copy_path_options_for(&path, is_dir, explicit_repo_root.as_deref())
        })
        .unwrap_or_else(|| {
            resolve_copy_path_options(&path, is_dir, explicit_repo_root.as_deref(), None, None)
        });
    if options.is_empty() {
        return menu;
    }
    menu.submenu_with_icon(
        Some(Icon::new(LucideIcon::Copy)),
        "复制路径/引用",
        window,
        cx,
        move |mut sub, _, _| {
            sub = sub.min_w(px(280.)).max_w(px(460.));
            for opt in &options {
                let label = opt.label.clone();
                let value = opt.value.clone();
                let preview = opt.value.clone();
                let label_for_copy = opt.label.clone();
                let w = app_weak.clone();
                sub = sub.item(
                    PopupMenuItem::element(move |_, cx| {
                        let theme = cx.theme();
                        h_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .child(label.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .max_w(px(260.))
                                    .text_right()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(preview.clone()),
                            )
                    })
                    .on_click(move |_, _, cx| {
                        if let Some(ent) = w.upgrade() {
                            ent.update(cx, |this, cx| {
                                this.copy_text_to_clipboard(value.clone(), &label_for_copy, cx);
                            });
                        }
                    }),
                );
            }
            sub
        },
    )
}

/// 为右键上下文菜单挂载「在文件管理器中打开」项
pub(crate) fn append_reveal_in_file_manager_item(
    menu: PopupMenu,
    path: PathBuf,
    is_dir: bool,
    disabled: bool,
    app_weak: WeakEntity<ArbiterApp>,
) -> PopupMenu {
    menu.item(
        PopupMenuItem::new("在文件管理器中打开")
            .icon(LucideIcon::FolderOpen)
            .disabled(disabled)
            .on_click(move |_, _, cx| {
                if let Some(ent) = app_weak.upgrade() {
                    ent.update(cx, |this, cx| {
                        this.reveal_path_in_file_manager(&path, is_dir, cx);
                    });
                }
            }),
    )
}

/// 渲染批注 / 变更讨论目标终端下拉选择器（支持 @单个终端 或 全部终端广播）
pub(crate) fn render_review_target_picker(
    id: &'static str,
    ws_id: WorkspaceId,
    app: &ArbiterApp,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let live: Vec<_> = app
        .hub
        .workspace_terminals(ws_id)
        .into_iter()
        .filter(|t| t.is_alive())
        .collect();
    if live.is_empty() {
        return Button::new(SharedString::from(format!("{id}-spawn")))
            .secondary()
            .with_size(Size::XSmall)
            .icon(LucideIcon::Plus)
            .label("启动终端")
            .on_click(cx.listener(|this, _, window, cx| {
                this.spawn_terminal_auto(None, window, cx);
            }))
            .into_any_element();
    }

    let (label, _) = app.resolved_review_targets(ws_id);
    let current_target = app.review_target.clone();
    let active_term = app.active_terminal.clone();
    let app_weak = cx.weak_entity();
    let names: Vec<String> = live.iter().map(|t| t.agent_name.clone()).collect();

    Button::new(id)
        .secondary()
        .with_size(Size::XSmall)
        .icon(LucideIcon::Terminal)
        .label(label)
        .dropdown_menu(move |mut menu, _, _| {
            for name in &names {
                let checked = current_target.as_deref() == Some(name.as_str())
                    || (current_target.is_none() && active_term.as_deref() == Some(name.as_str()));
                let n = name.clone();
                let w = app_weak.clone();
                menu = menu.item(
                    PopupMenuItem::new(format!("@{n}"))
                        .checked(checked)
                        .on_click(move |_, _, cx| {
                            if let Some(ent) = w.upgrade() {
                                ent.update(cx, |this, cx| {
                                    this.review_target = Some(n.clone());
                                    this.activate_workspace_terminal(ws_id, Some(n.clone()));
                                    cx.notify();
                                });
                            }
                        }),
                );
            }
            if names.len() >= 2 {
                let w_all = app_weak.clone();
                let all_checked = current_target.as_deref() == Some("*");
                menu = menu.separator().item(
                    PopupMenuItem::new("全部终端 (@all)")
                        .checked(all_checked)
                        .on_click(move |_, _, cx| {
                            if let Some(ent) = w_all.upgrade() {
                                ent.update(cx, |this, cx| {
                                    this.review_target = Some("*".to_string());
                                    cx.notify();
                                });
                            }
                        }),
                );
            }
            menu
        })
        .into_any_element()
}

fn sub_mode_btn(
    id: &'static str,
    label: String,
    icon: LucideIcon,
    target: CodeSubMode,
    current: CodeSubMode,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> impl IntoElement {
    let active = target == current;
    ui_tokens::segmented_item_with_icon(id, icon, label, active, theme)
        .px_2()
        .on_mouse_down(MouseButton::Left, |_, window, _| {
            window.prevent_default();
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.show_git_log_repo_popover = false;
            this.code_sub_mode = target;
            match target {
                CodeSubMode::Changes => this.refresh_diffs_with_repo_rescan(cx),
                CodeSubMode::History => this.refresh_diffs_with_repo_rescan(cx),
                CodeSubMode::Files => {}
            }
            cx.notify();
        }))
}

fn doc_mode_btn(
    id: &'static str,
    label: &'static str,
    icon: LucideIcon,
    target: DocViewMode,
    current: DocViewMode,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> impl IntoElement {
    let active = target == current;
    ui_tokens::segmented_item_with_icon(id, icon, label, active, theme)
        .h(px(22.))
        .px_2()
        .on_mouse_down(MouseButton::Left, |_, window, _| {
            window.prevent_default();
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.doc_view_mode = target;
            cx.notify();
        }))
}

/// 渲染统一「文件视图」（文件 | 变更 | 历史 子选项 + 伴随终端）
pub fn render_code_view(
    app: &mut ArbiterApp,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> impl IntoElement {
    let theme = cx.theme().clone();
    let (Some(project), Some(ws)) = (app.active_project(), app.active_workspace()) else {
        return v_flex()
            .flex_1()
            .h_full()
            .items_center()
            .justify_center()
            .child(ui_tokens::empty_state_view(
                LucideIcon::FolderOpen,
                "请先选择工作区",
                "选择工作区后查看",
                &theme,
            ))
            .into_any_element();
    };

    let changed_total: usize = app.diff_groups.iter().map(|g| g.files.len()).sum();
    let changes_label = if changed_total > 0 {
        format!("变更 {changed_total}")
    } else {
        "变更".to_string()
    };

    let sub_tabs = ui_tokens::segmented_bar(&theme)
        .child(sub_mode_btn(
            "code-sub-files",
            "文件".to_string(),
            LucideIcon::FileCode,
            CodeSubMode::Files,
            app.code_sub_mode,
            &theme,
            cx,
        ))
        .child(sub_mode_btn(
            "code-sub-changes",
            changes_label,
            LucideIcon::GitBranch,
            CodeSubMode::Changes,
            app.code_sub_mode,
            &theme,
            cx,
        ))
        .child(sub_mode_btn(
            "code-sub-history",
            "历史".to_string(),
            LucideIcon::Clock,
            CodeSubMode::History,
            app.code_sub_mode,
            &theme,
            cx,
        ));

    let mut top_bar = h_flex()
        .h(px(ui_tokens::TOOLBAR_H))
        .px_3()
        .gap_2()
        .items_center()
        .justify_between()
        .overflow_hidden()
        .border_b_1()
        .border_color(theme.border)
        .bg(theme.sidebar)
        .child(sub_tabs);

    match app.code_sub_mode {
        CodeSubMode::Files => {
            let is_text_file = app.current_file_kind == OpenFileKind::Text;
            let file_title = app
                .current_file
                .as_ref()
                .map(|p| {
                    let (rn, rel) = app.workspace_relative_path(p);
                    let base = if rn == "workspace" {
                        p.display().to_string()
                    } else {
                        format!("{rn}/{rel}")
                    };
                    let ro = if is_text_file && app.current_file_readonly {
                        " [只读]"
                    } else {
                        ""
                    };
                    format!("{base}{ro}")
                })
                .unwrap_or_default();
            let file_title_tip = file_title.clone();
            let has_current_file = app.current_file.is_some();
            let cur_dirty = app
                .current_file
                .as_ref()
                .is_some_and(|cf| app.open_files.iter().any(|t| t.path == *cf && t.dirty));
            let dirty_total = app
                .open_files
                .iter()
                .filter(|t| t.dirty && !t.readonly && t.kind == OpenFileKind::Text)
                .count();
            let cur_file_for_rename = app.current_file.clone();

            top_bar = top_bar.child(
                h_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .gap_1p5()
                    .items_center()
                    .when(app.code_tree_collapsed, |el| {
                        el.child(
                            Button::new("code-expand-tree")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::PanelLeftOpen)
                                .label("文件")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.code_tree_collapsed = false;
                                    cx.notify();
                                })),
                        )
                    })
                    .child({
                        let cur_file_for_bar = app.current_file.clone();
                        let app_weak_tb = cx.weak_entity();
                        let title_color = if is_text_file && app.current_file_readonly {
                            ui_tokens::semantic_warning(&theme)
                        } else {
                            theme.foreground
                        };
                        if let Some(cur_path) = cur_file_for_bar {
                            let cur_click = cur_path.clone();
                            let cur_ctx = cur_path.clone();
                            let tip_with_hint = format!(
                                "{file_title_tip}\n点击或按 {COPY_PATH_SHORTCUT_HINT} 复制路径/引用（右键展开菜单）"
                            );
                            h_flex()
                                .id("code-toolbar-file-path")
                                .flex_1()
                                .min_w(px(0.))
                                .items_center()
                                .gap_1p5()
                                .px_1()
                                .py_0p5()
                                .rounded_sm()
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.accent.opacity(0.5)))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tip_with_hint.clone()).build(window, cx)
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.selected_tree_target = Some((cur_click.clone(), false));
                                    this.open_copy_path_picker_for(
                                        cur_click.clone(),
                                        false,
                                        None,
                                        window,
                                        cx,
                                    );
                                }))
                                .child(
                                    div()
                                        .min_w(px(0.))
                                        .text_xs()
                                        .whitespace_nowrap()
                                        .text_color(title_color)
                                        .truncate()
                                        .child(file_title),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .px_1()
                                        .rounded(px(3.))
                                        .bg(theme.muted.opacity(0.7))
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(COPY_PATH_SHORTCUT_HINT),
                                )
                                .context_menu(move |menu, window, cx| {
                                    let menu = append_copy_path_submenu(
                                        menu,
                                        cur_ctx.clone(),
                                        false,
                                        None,
                                        app_weak_tb.clone(),
                                        window,
                                        cx,
                                    );
                                    append_reveal_in_file_manager_item(
                                        menu,
                                        cur_ctx.clone(),
                                        false,
                                        false,
                                        app_weak_tb.clone(),
                                    )
                                })
                                .into_any_element()
                        } else {
                            div()
                                .id("code-toolbar-file-path")
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .whitespace_nowrap()
                                .text_color(title_color)
                                .truncate()
                                .child(file_title)
                                .into_any_element()
                        }
                    })
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_1p5()
                            .when(
                                has_current_file && is_text_file && app.current_file_readonly,
                                |el| {
                                    el.child(
                                        Button::new("code-unlock-readonly")
                                            .secondary()
                                            .with_size(Size::XSmall)
                                            .icon(LucideIcon::LockOpen)
                                            .label("解锁编辑")
                                            .tooltip("解除当前文件的只读锁定以便直接修改保存")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.unlock_current_file_for_edit(window, cx);
                                            })),
                                    )
                                },
                            )
                            .when(app.highlighted_jump_line.is_some(), |el| {
                                let (ln, col) = app.highlighted_jump_line.unwrap_or((0, 0));
                                el.child(
                                    Button::new("code-jump-badge")
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::Crosshair)
                                        .label(format!("L{}:{}", ln + 1, col + 1))
                                        .tooltip("重新定位")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.reveal_editor_target(ln, col, true, window, cx);
                                        })),
                                )
                            })
                            .when_some(
                                app.current_file
                                    .as_ref()
                                    .filter(|_| is_text_file)
                                    .and_then(|p| doc_preview_kind(p).map(|k| (p.clone(), k))),
                                |el, (cur_path, pkind)| {
                                    let cur_mode = app.doc_view_mode;
                                    el.when(cur_mode == DocViewMode::Preview, |el2| {
                                        el2.child(
                                            Button::new("doc-quick-edit")
                                                .secondary()
                                                .with_size(Size::XSmall)
                                                .icon(LucideIcon::Pencil)
                                                .label("编辑")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.doc_view_mode = DocViewMode::Split;
                                                    if let Some(p) = &this.current_file
                                                        && let Some(t) = this
                                                            .open_files
                                                            .iter_mut()
                                                            .find(|t| &t.path == p)
                                                    {
                                                        t.doc_view_mode = this.doc_view_mode;
                                                    }
                                                    let ed = this.code_editor.clone();
                                                    window.defer(cx, move |window, cx| {
                                                        ed.update(cx, |e, cx| e.focus(window, cx));
                                                    });
                                                    cx.notify();
                                                })),
                                        )
                                    })
                                    .child(
                                        ui_tokens::segmented_bar(&theme)
                                            .child(doc_mode_btn(
                                                "doc-mode-preview",
                                                "预览",
                                                LucideIcon::Eye,
                                                DocViewMode::Preview,
                                                cur_mode,
                                                &theme,
                                                cx,
                                            ))
                                            .child(doc_mode_btn(
                                                "doc-mode-split",
                                                "分栏",
                                                LucideIcon::Columns2,
                                                DocViewMode::Split,
                                                cur_mode,
                                                &theme,
                                                cx,
                                            ))
                                            .child(doc_mode_btn(
                                                "doc-mode-source",
                                                "源码",
                                                LucideIcon::Code,
                                                DocViewMode::Source,
                                                cur_mode,
                                                &theme,
                                                cx,
                                            )),
                                    )
                                    .when(
                                        pkind == DocPreviewKind::Html,
                                        |el2| {
                                            let p_open = cur_path.clone();
                                            el2.child(
                                                Button::new("code-open-html-browser")
                                                    .secondary()
                                                    .with_size(Size::XSmall)
                                                    .icon(LucideIcon::Globe)
                                                    .label("浏览器打开")
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            this.open_path_in_os(&p_open, cx);
                                                        },
                                                    )),
                                            )
                                        },
                                    )
                                },
                            )
                            .when(has_current_file && is_text_file, |el| {
                                el.child(
                                    Button::new("code-find-replace-in-file")
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::Replace)
                                        .tooltip("文件内查找与替换 (⌘F / ⌘⇧F)")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.trigger_editor_find_or_replace(true, window, cx);
                                        })),
                                )
                            })
                            .when_some(
                                cur_file_for_rename.filter(|_| !app.current_file_readonly),
                                |el, cur_p| {
                                    let fname = cur_p
                                        .file_name()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or("")
                                        .to_string();
                                    el.child(
                                        Button::new("code-rename-current-file")
                                            .ghost()
                                            .with_size(Size::XSmall)
                                            .icon(LucideIcon::Pencil)
                                            .tooltip("重命名当前文件")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_rename_modal(
                                                    RenameTarget::File {
                                                        path: cur_p.clone(),
                                                        current_name: fname.clone(),
                                                    },
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                },
                            )
                            .when(has_current_file && !is_text_file, |el| {
                                let p_open = app.current_file.clone().unwrap_or_default();
                                let p_dir = p_open.clone();
                                el.child(
                                    Button::new("code-open-os-default")
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::ExternalLink)
                                        .label("默认应用打开")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.open_path_in_os(&p_open, cx);
                                        })),
                                )
                                .child(
                                    Button::new("code-open-parent-dir")
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::FolderOpen)
                                        .label("所在目录")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let target = p_dir.parent().unwrap_or(&p_dir);
                                            this.open_path_in_os(target, cx);
                                        })),
                                )
                            })
                            .when(
                                has_current_file && is_text_file && !app.current_file_readonly,
                                |el| {
                                    let save_btn = Button::new("code-save-file")
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::Save)
                                        .label(if cur_dirty { "保存 *" } else { "保存" });
                                    let save_btn = if cur_dirty {
                                        save_btn.primary()
                                    } else {
                                        save_btn.secondary()
                                    };
                                    el.child(save_btn.on_click(cx.listener(|this, _, _, cx| {
                                        this.save_current_code_file(cx);
                                    })))
                                },
                            )
                            .when(is_text_file, |el| {
                                let auto_btn = Button::new("code-auto-save-toggle")
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::RefreshCw)
                                    .label(if app.editor_auto_save {
                                        "自动保存: 开"
                                    } else {
                                        "自动保存: 关"
                                    })
                                    .tooltip("切换编辑后自动防抖保存");
                                let auto_btn = if app.editor_auto_save {
                                    auto_btn.secondary()
                                } else {
                                    auto_btn.ghost()
                                };
                                el.child(auto_btn.on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_editor_auto_save(cx);
                                })))
                            })
                            .when(dirty_total > 1, |el| {
                                el.child(
                                    Button::new("code-save-all-files")
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::SaveAll)
                                        .label(format!("全部保存 ({dirty_total})"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.save_all_open_files(cx);
                                        })),
                                )
                            })
                            .when(has_current_file, |el| {
                                el.child(
                                    Button::new("code-send-location")
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::SendHorizontal)
                                        .label("发送定位")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.send_current_location_to_terminal(cx);
                                        })),
                                )
                            }),
                    ),
            );
        }
        CodeSubMode::Changes => {
            let app_weak = cx.weak_entity();
            top_bar = top_bar.child(
                h_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .when(app.diff_list_collapsed, |el| {
                                el.child(
                                    Button::new("diff-expand-list")
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::PanelLeftOpen)
                                        .label("列表")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.diff_list_collapsed = false;
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                Button::new("diff-git-pull-all")
                                    .primary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::ArrowDownToLine)
                                    .label("拉取")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.pull_workspace_repos(None, cx);
                                    })),
                            )
                            .child(
                                Button::new("diff-git-push-all")
                                    .secondary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::ArrowUpFromLine)
                                    .label("推送")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.push_workspace_repos(None, cx);
                                    })),
                            )
                            .child(
                                Button::new("diff-git-merge-btn")
                                    .secondary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::GitMerge)
                                    .label("合并")
                                    .tooltip("选择仓库与分支执行合并（合并前自动拉取双方最新代码）")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_git_ops_modal(None, cx);
                                    })),
                            )
                            .child(
                                Button::new("diff-git-branches")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::GitBranch)
                                    .label("分支")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_git_ops_modal(None, cx);
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .when_some(app.git_busy_label.as_ref(), |el, busy| {
                                el.child(
                                    div()
                                        .max_w(px(220.))
                                        .px_2()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(theme.primary.opacity(0.14))
                                        .text_xs()
                                        .whitespace_nowrap()
                                        .truncate()
                                        .text_color(theme.primary)
                                        .child(busy.clone()),
                                )
                            })
                            .child(
                                Button::new("diff-refresh-all")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::RefreshCw)
                                    .label("刷新")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.refresh_diffs(cx);
                                    })),
                            )
                            .child({
                                let w1 = app_weak.clone();
                                let w2 = app_weak.clone();
                                let w3 = app_weak.clone();
                                Button::new("diff-more-menu")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Ellipsis)
                                    .dropdown_menu(move |menu, _, _| {
                                        let w1 = w1.clone();
                                        let w2 = w2.clone();
                                        let w3 = w3.clone();
                                        menu.item(PopupMenuItem::new("暂存修改 (Stash)").on_click(
                                            move |_, window, cx| {
                                                if let Some(ent) = w1.upgrade() {
                                                    ent.update(cx, |this, cx| {
                                                        this.stash_workspace_or_repo(
                                                            None, false, window, cx,
                                                        );
                                                    });
                                                }
                                            },
                                        ))
                                        .item(PopupMenuItem::new("弹出暂存 (Stash Pop)").on_click(
                                            move |_, window, cx| {
                                                if let Some(ent) = w2.upgrade() {
                                                    ent.update(cx, |this, cx| {
                                                        this.stash_workspace_or_repo(
                                                            None, true, window, cx,
                                                        );
                                                    });
                                                }
                                            },
                                        ))
                                        .separator()
                                        .item(
                                            PopupMenuItem::new("发送变更摘要给 AI").on_click(
                                                move |_, _, cx| {
                                                    if let Some(ent) = w3.upgrade() {
                                                        ent.update(cx, |this, cx| {
                                                            this.send_diff_summary_to_ai(cx);
                                                        });
                                                    }
                                                },
                                            ),
                                        )
                                    })
                            }),
                    ),
            );
        }
        CodeSubMode::History => {
            if app.pending_clear_git_log_repo_search {
                app.pending_clear_git_log_repo_search = false;
                app.git_log_repo_search_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                });
            }
            let (filter_label, filter_tip) = if let Some(sel_path) =
                app.git_log_repo_filter.as_deref()
            {
                let options = app.history_repo_options();
                let sel_norm = canonical_or_normalized_path(sel_path);
                if let Some(matched) = options
                    .iter()
                    .find(|o| canonical_or_normalized_path(&o.repo_path) == sel_norm)
                {
                    let dup = options
                        .iter()
                        .filter(|o| o.repo_name == matched.repo_name)
                        .count()
                        > 1;
                    let display_name = if dup {
                        matched
                            .repo_path
                            .parent()
                            .and_then(|p| p.file_name())
                            .map(|p| format!("{}/{}", p.to_string_lossy(), matched.repo_name))
                            .unwrap_or_else(|| matched.repo_name.clone())
                    } else {
                        matched.repo_name.clone()
                    };
                    let tip = format!("仓库: {display_name}\n{}", matched.repo_path.display());
                    (format!("仓库: {display_name}"), tip)
                } else {
                    let fallback = sel_path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| sel_path.display().to_string());
                    (
                        format!("仓库: {fallback}"),
                        format!("仓库: {fallback}\n{}", sel_path.display()),
                    )
                }
            } else {
                ("全部仓库".to_string(), "全部仓库".to_string())
            };
            let search_focus_handle = app.git_log_repo_search_input.read(cx).focus_handle(cx);
            let app_weak = cx.weak_entity();
            let w_open = app_weak.clone();
            let w_content = app_weak.clone();

            let trigger_btn = Button::new("log-repo-filter-btn")
                .secondary()
                .with_size(Size::XSmall)
                .max_w(px(220.))
                .label(filter_label)
                .tooltip(filter_tip);

            top_bar = top_bar.child(
                h_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .justify_end()
                    .items_center()
                    .gap_1p5()
                    .child(
                        Popover::new("log-repo-filter-popover")
                            .anchor(Anchor::TopLeft)
                            .p_2()
                            .w(px(320.))
                            .open(app.show_git_log_repo_popover)
                            .track_focus(&search_focus_handle)
                            .trigger(trigger_btn)
                            .on_open_change(move |open, window, cx| {
                                if let Some(ent) = w_open.upgrade() {
                                    ent.update(cx, |this, cx| {
                                        this.show_git_log_repo_popover = *open;
                                        if *open {
                                            this.git_log_repo_search_input.update(
                                                cx,
                                                |input, cx| {
                                                    input.set_value("", window, cx);
                                                    input.focus(window, cx);
                                                },
                                            );
                                            if let Some(pid) = this.active_project_id {
                                                this.schedule_project_repo_rescan(
                                                    pid, false, false, cx,
                                                );
                                            }
                                        }
                                        cx.notify();
                                    });
                                }
                            })
                            .content(move |_, _, cx| {
                                let Some(ent) = w_content.upgrade() else {
                                    return div().into_any_element();
                                };
                                let theme = cx.theme().clone();
                                let tokens = ui_tokens::UiTokens::from_theme(&theme);
                                let (search_input, selected_repo, options) = {
                                    let app = ent.read(cx);
                                    (
                                        app.git_log_repo_search_input.clone(),
                                        app.git_log_repo_filter.clone(),
                                        app.history_repo_options(),
                                    )
                                };
                                let raw_query = search_input.read(cx).value().to_string();
                                let has_query = !raw_query.trim().is_empty();
                                let query_terms: Vec<String> = raw_query
                                    .split_whitespace()
                                    .map(str::to_lowercase)
                                    .collect();
                                let matches_option = |o: &HistoryRepoOption| -> bool {
                                    if query_terms.is_empty() {
                                        return true;
                                    }
                                    let ro_tag = if o.is_reference { "[只读]" } else { "" };
                                    let lower = format!(
                                        "{} {} {} {}",
                                        o.repo_name,
                                        o.branch,
                                        ro_tag,
                                        o.repo_path.display()
                                    )
                                    .to_lowercase();
                                    query_terms.iter().all(|t| lower.contains(t.as_str()))
                                };

                                let mut name_counts: HashMap<String, usize> =
                                    HashMap::with_capacity(options.len());
                                for opt in &options {
                                    *name_counts.entry(opt.repo_name.clone()).or_insert(0) += 1;
                                }
                                let selected_norm = selected_repo
                                    .as_deref()
                                    .map(canonical_or_normalized_path);
                                let (active_opts, ref_opts): (
                                    Vec<HistoryRepoOption>,
                                    Vec<HistoryRepoOption>,
                                ) = options.into_iter().partition(|o| !o.is_reference);
                                let total_active = active_opts.len();
                                let total_ref = ref_opts.len();
                                let matched_active: Vec<HistoryRepoOption> = active_opts
                                    .into_iter()
                                    .filter(matches_option)
                                    .collect();
                                let matched_refs: Vec<HistoryRepoOption> =
                                    ref_opts.into_iter().filter(matches_option).collect();

                                let clear_input = search_input.clone();
                                let search_bar = h_flex()
                                    .gap_1()
                                    .items_center()
                                    .pb_1p5()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .child(Input::new(&search_input).small()),
                                    )
                                    .when(has_query, |el| {
                                        el.child(
                                            Button::new("log-repo-search-clear")
                                                .ghost()
                                                .with_size(Size::XSmall)
                                                .icon(LucideIcon::X)
                                                .tooltip("清空搜索词")
                                                .on_click(move |_, window, cx| {
                                                    clear_input.update(cx, |input, cx| {
                                                        input.set_value("", window, cx);
                                                        input.focus(window, cx);
                                                    });
                                                }),
                                        )
                                    });

                                let is_all_sel = selected_repo.is_none();
                                let clear_label = if is_all_sel {
                                    if total_ref > 0 {
                                        format!("全部已挂载仓库 ({total_active})")
                                    } else {
                                        format!("全部仓库 ({total_active})")
                                    }
                                } else {
                                    "清除筛选（全部仓库）".to_string()
                                };
                                let w_clear = w_content.clone();
                                let clear_row = h_flex()
                                    .id("log-repo-filter-clear")
                                    .w_full()
                                    .mb_1()
                                    .px_2()
                                    .py_1()
                                    .gap_1p5()
                                    .items_center()
                                    .rounded(px(4.))
                                    .cursor_pointer()
                                    .bg(if is_all_sel {
                                        tokens.row_active
                                    } else {
                                        theme.transparent
                                    })
                                    .hover(move |s| {
                                        s.bg(if is_all_sel {
                                            tokens.row_active
                                        } else {
                                            tokens.row_hover
                                        })
                                    })
                                    .child(
                                        Icon::new(if is_all_sel {
                                            LucideIcon::Check
                                        } else {
                                            LucideIcon::RotateCcw
                                        })
                                        .size(px(12.))
                                        .text_color(if is_all_sel {
                                            theme.primary
                                        } else {
                                            theme.muted_foreground
                                        }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(if is_all_sel {
                                                FontWeight::MEDIUM
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(if is_all_sel {
                                                theme.primary
                                            } else {
                                                theme.foreground
                                            })
                                            .child(clear_label),
                                    )
                                    .on_click(cx.listener(move |state, _, window, cx| {
                                        state.dismiss(window, cx);
                                        if let Some(ent) = w_clear.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.show_git_log_repo_popover = false;
                                                this.git_log_repo_filter = None;
                                                this.git_log_repo_search_input.update(
                                                    cx,
                                                    |input, cx| {
                                                        input.set_value("", window, cx);
                                                    },
                                                );
                                                this.refresh_git_commits_only(cx);
                                                cx.notify();
                                            });
                                        }
                                    }));

                                let mut list_col = v_flex()
                                    .id("log-repo-filter-scroll")
                                    .max_h(px(280.))
                                    .overflow_y_scroll()
                                    .gap(px(2.));

                                let render_repo_items =
                                    |mut col: Stateful<Div>,
                                     items: Vec<HistoryRepoOption>,
                                     prefix: &str,
                                     cx: &mut Context<PopoverState>| {
                                        for (idx, opt) in items.into_iter().enumerate() {
                                            let opt_norm =
                                                canonical_or_normalized_path(&opt.repo_path);
                                            let is_sel = selected_norm
                                                .as_deref()
                                                .is_some_and(|p| p == opt_norm.as_path());
                                            let dup_name = name_counts
                                                .get(&opt.repo_name)
                                                .copied()
                                                .unwrap_or(0)
                                                > 1;
                                            let display_name = if dup_name {
                                                opt.repo_path
                                                    .parent()
                                                    .and_then(|p| p.file_name())
                                                    .map(|p| {
                                                        format!(
                                                            "{}/{}",
                                                            p.to_string_lossy(),
                                                            opt.repo_name
                                                        )
                                                    })
                                                    .unwrap_or_else(|| opt.repo_name.clone())
                                            } else {
                                                opt.repo_name.clone()
                                            };
                                            let target = opt_norm;
                                            let ro_suffix =
                                                if opt.is_reference { " [只读]" } else { "" };
                                            let tip = if opt.branch.trim().is_empty() {
                                                format!(
                                                    "{}{}\n{}",
                                                    display_name,
                                                    ro_suffix,
                                                    opt.repo_path.display()
                                                )
                                            } else {
                                                format!(
                                                    "{}{} ({})\n{}",
                                                    display_name,
                                                    ro_suffix,
                                                    opt.branch,
                                                    opt.repo_path.display()
                                                )
                                            };
                                            let w = w_content.clone();
                                            let icon = if is_sel {
                                                LucideIcon::Check
                                            } else if opt.is_reference {
                                                LucideIcon::Lock
                                            } else {
                                                LucideIcon::GitBranch
                                            };
                                            col = col.child(
                                                h_flex()
                                                    .id(SharedString::from(format!(
                                                        "{prefix}-{idx}"
                                                    )))
                                                    .w_full()
                                                    .px_2()
                                                    .py_1()
                                                    .gap_1p5()
                                                    .items_center()
                                                    .rounded(px(4.))
                                                    .cursor_pointer()
                                                    .bg(if is_sel {
                                                        tokens.row_active
                                                    } else {
                                                        theme.transparent
                                                    })
                                                    .hover(move |s| {
                                                        s.bg(if is_sel {
                                                            tokens.row_active
                                                        } else {
                                                            tokens.row_hover
                                                        })
                                                    })
                                                    .tooltip(move |window, cx| {
                                                        Tooltip::new(tip.clone()).build(window, cx)
                                                    })
                                                    .child(
                                                        Icon::new(icon)
                                                            .size(px(12.))
                                                            .text_color(if is_sel {
                                                                theme.primary
                                                            } else {
                                                                theme.muted_foreground
                                                            }),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w(px(0.))
                                                            .truncate()
                                                            .text_xs()
                                                            .text_color(if is_sel {
                                                                theme.primary
                                                            } else {
                                                                theme.foreground
                                                            })
                                                            .child(display_name),
                                                    )
                                                    .when(opt.is_reference, |el| {
                                                        el.child(
                                                            div()
                                                                .flex_shrink_0()
                                                                .text_xs()
                                                                .text_color(theme.muted_foreground)
                                                                .child("[只读]"),
                                                        )
                                                    })
                                                    .when(!opt.branch.trim().is_empty(), |el| {
                                                        el.child(
                                                            div()
                                                                .flex_shrink_0()
                                                                .max_w(px(90.))
                                                                .truncate()
                                                                .px_1()
                                                                .rounded(px(3.))
                                                                .bg(theme.muted)
                                                                .text_xs()
                                                                .text_color(theme.muted_foreground)
                                                                .child(opt.branch),
                                                        )
                                                    })
                                                    .on_click(cx.listener(
                                                        move |state, _, window, cx| {
                                                            state.dismiss(window, cx);
                                                            if let Some(ent) = w.upgrade() {
                                                                ent.update(cx, |this, cx| {
                                                                    this.show_git_log_repo_popover =
                                                                        false;
                                                                    this.git_log_repo_filter =
                                                                        Some(target.clone());
                                                                    this.refresh_git_commits_only(
                                                                        cx,
                                                                    );
                                                                    cx.notify();
                                                                });
                                                            }
                                                        },
                                                    )),
                                            );
                                        }
                                        col
                                    };

                                let no_repo_match =
                                    matched_active.is_empty() && matched_refs.is_empty();
                                list_col = render_repo_items(
                                    list_col,
                                    matched_active,
                                    "log-repo-opt-act",
                                    cx,
                                );

                                if !matched_refs.is_empty() {
                                    list_col = list_col.child(
                                        div()
                                            .px_2()
                                            .pt_1p5()
                                            .pb_0p5()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.muted_foreground)
                                            .child(format!(
                                                "参考仓库 ({}/{total_ref})",
                                                matched_refs.len()
                                            )),
                                    );
                                    list_col = render_repo_items(
                                        list_col,
                                        matched_refs,
                                        "log-repo-opt-ref",
                                        cx,
                                    );
                                }

                                if no_repo_match {
                                    list_col = list_col.child(
                                        div()
                                            .px_2()
                                            .py_2()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child("没有匹配的仓库"),
                                    );
                                }

                                v_flex()
                                    .w_full()
                                    .child(search_bar)
                                    .child(clear_row)
                                    .child(list_col)
                                    .into_any_element()
                            }),
                    )
                    .child(
                        div()
                            .w(px(220.))
                            .child(Input::new(&app.git_log_search_input).small()),
                    )
                    .child(
                        Button::new("log-refresh-btn")
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::RefreshCw)
                            .label("刷新")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.active_project_id.is_some() {
                                    this.force_refresh_diffs_with_repo_rescan(cx);
                                } else {
                                    this.refresh_diffs(cx);
                                }
                            })),
                    ),
            );
        }
    }

    let body: AnyElement = match app.code_sub_mode {
        CodeSubMode::Changes => render_changes_subview(app, window, cx),
        CodeSubMode::History => render_history_subview(app, window, cx),
        CodeSubMode::Files => {
            let mut tree_pane = v_flex()
                .size_full()
                .overflow_hidden()
                .bg(theme.sidebar)
                .p_2()
                .gap_1p5();

            let is_wt = ws.is_worktree();
            tree_pane = tree_pane.child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .truncate()
                            .child("文件"),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_0p5()
                            .child(
                                Button::new("code-tree-new-file")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::FilePlus)
                                    .tooltip("新建文件 (⌘N)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.begin_inline_create(None, false, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("code-tree-new-dir")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::FolderPlus)
                                    .tooltip("新建目录")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.begin_inline_create(None, true, window, cx);
                                    })),
                            )
                            .when(is_wt, |el| {
                                el.child(
                                    Button::new("code-toggle-repo-mount")
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .label(if app.show_repo_mount_panel {
                                            "收起"
                                        } else {
                                            "子仓"
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.show_repo_mount_panel =
                                                !this.show_repo_mount_panel;
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                Button::new("code-expand-all-nodes")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::ChevronsUpDown)
                                    .tooltip("展开所有目录")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.expand_all_code_tree(cx);
                                    })),
                            )
                            .child(
                                Button::new("code-collapse-all-nodes")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::ChevronsDownUp)
                                    .tooltip("折叠所有目录")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.collapse_all_code_tree(cx);
                                    })),
                            )
                            .child(
                                Button::new("code-collapse-tree")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::PanelLeftClose)
                                    .tooltip("折叠文件树")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.code_tree_collapsed = true;
                                        cx.notify();
                                    })),
                            ),
                    ),
            );

            let mount_box_opt = if is_wt && app.show_repo_mount_panel {
                let mounted_names: Vec<String> = ws
                    .worktree_spec()
                    .map(|s| {
                        s.mounted_repos
                            .iter()
                            .map(|r| r.repo_name.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                let mut sorted_repos = project.discovered_repos.clone();
                sorted_repos.sort_by_key(|r| (!mounted_names.contains(&r.name), r.name.clone()));

                let mut mount_box = v_flex()
                    .id("repo-mount-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .p_1p5()
                    .gap_1()
                    .rounded_sm()
                    .bg(theme.secondary)
                    .border_1()
                    .border_color(theme.border);

                for repo in &sorted_repos {
                    let rname = repo.name.clone();
                    let is_mounted = mounted_names.contains(&rname);
                    let is_busy = app.is_repo_op_busy(ws.id, &rname);
                    let rname_act = rname.clone();
                    let mount_tip = rname.clone();
                    mount_box =
                        mount_box.child(
                            h_flex()
                                .flex_shrink_0()
                                .items_center()
                                .justify_between()
                                .gap_1()
                                .child(
                                    div()
                                        .id(SharedString::from(format!("wt-mount-name-{rname}")))
                                        .flex_1()
                                        .min_w(px(0.))
                                        .text_xs()
                                        .text_color(theme.foreground)
                                        .truncate()
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(mount_tip.clone()).build(window, cx)
                                        })
                                        .child(rname),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "wt-mount-btn-{}",
                                        repo.name
                                    )))
                                    .with_size(Size::XSmall)
                                    .disabled(is_busy)
                                    .label(if is_busy {
                                        "处理中"
                                    } else if is_mounted {
                                        "卸载"
                                    } else {
                                        "挂载"
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if is_busy {
                                            return;
                                        }
                                        if is_mounted {
                                            this.unmount_sub_repo(rname_act.clone(), false, cx);
                                        } else {
                                            this.mount_sub_repo(rname_act.clone(), cx);
                                        }
                                    })),
                                ),
                        );
                }
                Some(mount_box)
            } else {
                None
            };

            let mut tree_scroll = v_flex()
                .id("code-file-tree-scroll")
                .size_full()
                .overflow_y_scroll()
                .gap_1();

            match &ws.kind {
                WorkspaceKind::Physical {
                    worktree_spec: Some(spec),
                    ..
                } => {
                    if spec.mounted_repos.is_empty() {
                        tree_scroll = tree_scroll.child(
                            div()
                                .p_2()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("暂无挂载仓库"),
                        );
                    } else {
                        let app_weak_code = cx.weak_entity();
                        for mounted in &spec.mounted_repos {
                            let wt_path = mounted.worktree_path.clone();
                            let repo_expanded = app.expanded_dirs.contains(&wt_path);
                            let wt_path_click = wt_path.clone();
                            let wt_path_ctx = wt_path.clone();
                            let wt_path_menu_copy = wt_path.clone();
                            let hdr_tip = format!("{} [{}]", mounted.repo_name, mounted.branch);
                            let rname_menu = mounted.repo_name.clone();
                            let wt_path_open = wt_path.clone();
                            let weak_m = app_weak_code.clone();
                            let weak_ctx = app_weak_code.clone();
                            let is_wt_selected = app
                                .selected_tree_target
                                .as_ref()
                                .is_some_and(|(p, is_d)| *is_d && p == &wt_path);
                            tree_scroll = tree_scroll.child(
                                h_flex()
                                    .id(SharedString::from(format!(
                                        "wt-mounted-hdr-{}",
                                        mounted.repo_name
                                    )))
                                    .w_full()
                                    .h(px(26.))
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap_1p5()
                                    .px_1p5()
                                    .rounded(px(5.))
                                    .cursor_pointer()
                                    .bg(if is_wt_selected {
                                        theme.primary.opacity(0.14)
                                    } else {
                                        theme.primary.opacity(0.06)
                                    })
                                    .hover(|s| s.bg(theme.accent))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(hdr_tip.clone()).build(window, cx)
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.selected_tree_dir = Some(wt_path_click.clone());
                                        this.selected_tree_target =
                                            Some((wt_path_click.clone(), true));
                                        this.global_canvas_focus.focus(window, cx);
                                        if this.expanded_dirs.contains(&wt_path_click) {
                                            this.expanded_dirs.remove(&wt_path_click);
                                        } else {
                                            this.expanded_dirs.insert(wt_path_click.clone());
                                        }
                                        cx.notify();
                                    }))
                                    .child(
                                        Icon::new(if repo_expanded {
                                            LucideIcon::ChevronDown
                                        } else {
                                            LucideIcon::ChevronRight
                                        })
                                        .size(px(12.))
                                        .text_color(theme.muted_foreground),
                                    )
                                    .child(
                                        Icon::new(LucideIcon::GitBranch)
                                            .size(px(12.))
                                            .text_color(theme.primary),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.primary)
                                            .truncate()
                                            .child(mounted.repo_name.clone()),
                                    )
                                    .child(
                                        div()
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .child({
                                                let repo_menu_busy =
                                                    app.is_repo_op_busy(ws.id, &mounted.repo_name);
                                                Button::new(SharedString::from(format!(
                                                    "wt-mounted-menu-{}",
                                                    mounted.repo_name
                                                )))
                                                .ghost()
                                                .with_size(Size::XSmall)
                                                .icon(LucideIcon::Ellipsis)
                                                .dropdown_menu(move |menu, window, cx| {
                                                    let rn1 = rname_menu.clone();
                                                    let rn2 = rname_menu.clone();
                                                    let po = wt_path_open.clone();
                                                    let pc_path = wt_path_menu_copy.clone();
                                                    let p_nf = wt_path_open.clone();
                                                    let p_nd = wt_path_open.clone();
                                                    let w1 = weak_m.clone();
                                                    let w2 = weak_m.clone();
                                                    let w3 = weak_m.clone();
                                                    let w4 = weak_m.clone();
                                                    let w_nf = weak_m.clone();
                                                    let w_nd = weak_m.clone();
                                                    let menu = menu
                                                        .item(
                                                            PopupMenuItem::new("新建文件...")
                                                                .icon(LucideIcon::FilePlus)
                                                                .on_click(move |_, window, cx| {
                                                                    if let Some(ent) =
                                                                        w_nf.upgrade()
                                                                    {
                                                                        ent.update(cx, |this, cx| {
                                                                            this.begin_inline_create(
                                                                                Some(p_nf.clone()),
                                                                                false,
                                                                                window,
                                                                                cx,
                                                                            );
                                                                        });
                                                                    }
                                                                }),
                                                        )
                                                        .item(
                                                            PopupMenuItem::new("新建目录...")
                                                                .icon(LucideIcon::FolderPlus)
                                                                .on_click(move |_, window, cx| {
                                                                    if let Some(ent) =
                                                                        w_nd.upgrade()
                                                                    {
                                                                        ent.update(cx, |this, cx| {
                                                                            this.begin_inline_create(
                                                                                Some(p_nd.clone()),
                                                                                true,
                                                                                window,
                                                                                cx,
                                                                            );
                                                                        });
                                                                    }
                                                                }),
                                                        )
                                                        .separator()
                                                        .item(
                                                            PopupMenuItem::new(if repo_menu_busy {
                                                                "取消挂载（处理中...）"
                                                            } else {
                                                                "取消挂载"
                                                            })
                                                            .icon(LucideIcon::Trash)
                                                            .disabled(repo_menu_busy)
                                                            .on_click(move |_, _, cx| {
                                                                if repo_menu_busy {
                                                                    return;
                                                                }
                                                                if let Some(ent) = w1.upgrade() {
                                                                    ent.update(cx, |this, cx| {
                                                                        this.unmount_sub_repo(
                                                                            rn1.clone(),
                                                                            false,
                                                                            cx,
                                                                        );
                                                                    });
                                                                }
                                                            }),
                                                        )
                                                        .item(
                                                            PopupMenuItem::new(if repo_menu_busy {
                                                                "强制取消挂载（处理中...）"
                                                            } else {
                                                                "强制取消挂载（含未提交修改）"
                                                            })
                                                            .icon(LucideIcon::TriangleAlert)
                                                            .disabled(repo_menu_busy)
                                                            .on_click(move |_, _, cx| {
                                                                if repo_menu_busy {
                                                                    return;
                                                                }
                                                                if let Some(ent) = w2.upgrade() {
                                                                    ent.update(cx, |this, cx| {
                                                                        this.unmount_sub_repo(
                                                                            rn2.clone(),
                                                                            true,
                                                                            cx,
                                                                        );
                                                                    });
                                                                }
                                                            }),
                                                        )
                                                        .separator()
                                                        .item(
                                                            PopupMenuItem::new("在文件管理器中打开")
                                                                .icon(LucideIcon::FolderOpen)
                                                                .on_click(move |_, _, cx| {
                                                                    if let Some(ent) = w3.upgrade() {
                                                                        ent.update(cx, |this, cx| {
                                                                            this.reveal_path_in_file_manager(
                                                                                &po, true, cx,
                                                                            );
                                                                        });
                                                                    }
                                                                }),
                                                        );
                                                    append_copy_path_submenu(
                                                        menu,
                                                        pc_path.clone(),
                                                        true,
                                                        Some(pc_path),
                                                        w4,
                                                        window,
                                                        cx,
                                                    )
                                                })
                                            }),
                                    )
                                    .context_menu(move |menu, window, cx| {
                                        let menu = append_copy_path_submenu(
                                            menu,
                                            wt_path_ctx.clone(),
                                            true,
                                            Some(wt_path_ctx.clone()),
                                            weak_ctx.clone(),
                                            window,
                                            cx,
                                        );
                                        append_reveal_in_file_manager_item(
                                            menu,
                                            wt_path_ctx.clone(),
                                            true,
                                            false,
                                            weak_ctx.clone(),
                                        )
                                    }),
                            );
                            if repo_expanded {
                                if let Some(ic) = app
                                    .inline_create
                                    .as_ref()
                                    .filter(|ic| ic.parent_dir == wt_path)
                                {
                                    tree_scroll = tree_scroll.child(render_inline_create_row(
                                        ic,
                                        1,
                                        &theme,
                                        cx,
                                    ));
                                }
                                tree_scroll = render_dir_nodes(
                                    tree_scroll,
                                    &mounted.worktree_path,
                                    1,
                                    false,
                                    Some(&mounted.worktree_path),
                                    app,
                                    &theme,
                                    cx,
                                );
                            }
                        }
                    }

                    let ro_expanded = app.expanded_ro_ref.contains(&ws.id);
                    let ws_id_ro = ws.id;
                    tree_scroll = tree_scroll.child(
                        h_flex()
                            .id("code-ro-ref-toggle")
                            .w_full()
                            .h(px(26.))
                            .flex_shrink_0()
                            .mt_2()
                            .px_1p5()
                            .gap_1p5()
                            .items_center()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .bg(theme.muted.opacity(0.6))
                            .hover(|s| s.bg(theme.accent))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_ro_ref_expanded(ws_id_ro, cx);
                            }))
                            .child(
                                Icon::new(if ro_expanded {
                                    LucideIcon::ChevronDown
                                } else {
                                    LucideIcon::ChevronRight
                                })
                                .size(px(12.))
                                .text_color(theme.muted_foreground),
                            )
                            .child(
                                Icon::new(LucideIcon::Lock)
                                    .size(px(12.))
                                    .text_color(theme.muted_foreground),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child("参考仓库"),
                            ),
                    );
                    if ro_expanded {
                        let app_weak_ro = cx.weak_entity();
                        for repo in &project.discovered_repos {
                            let expanded = app.expanded_dirs.contains(&repo.abs_path);
                            let repo_path = repo.abs_path.clone();
                            let repo_path_ctx = repo.abs_path.clone();
                            let weak_ro = app_weak_ro.clone();
                            let rname = repo.name.clone();
                            let rtip = rname.clone();
                            let is_ro_selected = app
                                .selected_tree_target
                                .as_ref()
                                .is_some_and(|(p, is_d)| *is_d && p == &repo.abs_path);
                            tree_scroll = tree_scroll.child(
                                h_flex()
                                    .id(SharedString::from(format!(
                                        "ro-repo-{}",
                                        repo.abs_path.display()
                                    )))
                                    .w_full()
                                    .h(px(24.))
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap_1p5()
                                    .px_1p5()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .when(is_ro_selected, |el| el.bg(theme.accent.opacity(0.45)))
                                    .hover(|s| s.bg(theme.accent.opacity(0.6)))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(rtip.clone()).build(window, cx)
                                    })
                                    .child(
                                        Icon::new(if expanded {
                                            LucideIcon::ChevronDown
                                        } else {
                                            LucideIcon::ChevronRight
                                        })
                                        .size(px(12.))
                                        .text_color(theme.muted_foreground),
                                    )
                                    .child(div().flex_1().min_w(px(0.)).truncate().child(rname))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.selected_tree_target =
                                            Some((repo_path.clone(), true));
                                        this.global_canvas_focus.focus(window, cx);
                                        if this.expanded_dirs.contains(&repo_path) {
                                            this.expanded_dirs.remove(&repo_path);
                                        } else {
                                            this.expanded_dirs.insert(repo_path.clone());
                                        }
                                        cx.notify();
                                    }))
                                    .context_menu(move |menu, window, cx| {
                                        let menu = append_copy_path_submenu(
                                            menu,
                                            repo_path_ctx.clone(),
                                            true,
                                            Some(repo_path_ctx.clone()),
                                            weak_ro.clone(),
                                            window,
                                            cx,
                                        );
                                        append_reveal_in_file_manager_item(
                                            menu,
                                            repo_path_ctx.clone(),
                                            true,
                                            false,
                                            weak_ro.clone(),
                                        )
                                    }),
                            );
                            if expanded {
                                tree_scroll = render_dir_nodes(
                                    tree_scroll,
                                    &repo.abs_path,
                                    1,
                                    true,
                                    Some(&repo.abs_path),
                                    app,
                                    &theme,
                                    cx,
                                );
                            }
                        }
                    }
                }
                _ => {
                    let eff = ws.effective_dir(&project);
                    if let Some(ic) = app
                        .inline_create
                        .as_ref()
                        .filter(|ic| ic.parent_dir == *eff)
                    {
                        tree_scroll =
                            tree_scroll.child(render_inline_create_row(ic, 0, &theme, cx));
                    }
                    tree_scroll =
                        render_dir_nodes(tree_scroll, eff, 0, false, None, app, &theme, cx);
                }
            }

            tree_pane = if let Some(mount_box) = mount_box_opt {
                tree_pane.child(
                    v_resizable("code-mount-tree-split")
                        .child(
                            resizable_panel()
                                .size(px(160.))
                                .size_range(px(80.)..px(380.))
                                .child(div().size_full().overflow_hidden().child(mount_box)),
                        )
                        .child(
                            resizable_panel()
                                .size_range(px(120.)..Pixels::MAX)
                                .child(div().size_full().overflow_hidden().child(tree_scroll)),
                        ),
                )
            } else {
                tree_pane.child(tree_scroll)
            };

            let hint = if app.code_tree_collapsed {
                "点击左上角「文件」展开目录树、新建文件，或按 ⌘P 搜索打开"
            } else {
                "从左侧选择文件，点击右上角「+ 新建文件」，或按 ⌘P 搜索打开"
            };
            let right = render_code_editor_workspace(app, hint, false, &theme, window, cx);

            h_resizable("code-tree-editor-split")
                .child(
                    resizable_panel()
                        .size(px(270.))
                        .size_range(px(180.)..px(600.))
                        .fixed()
                        .visible(!app.code_tree_collapsed)
                        .child(tree_pane),
                )
                .child(resizable_panel().child(right))
                .into_any_element()
        }
    };

    let ws_id = ws.id;
    let main_workspace = v_flex()
        .flex_1()
        .size_full()
        .overflow_hidden()
        .bg(theme.background)
        .child(top_bar)
        .child(div().flex_1().overflow_hidden().child(body));

    match (app.code_terminal_mode, app.code_terminal_open) {
        (CodeTerminalMode::DockedBottom, true) => {
            let term_panel = render_code_embedded_terminal(app, ws_id, false, &theme, window, cx);
            v_resizable("code-view-bottom-terminal")
                .child(
                    resizable_panel()
                        .size_range(px(180.)..Pixels::MAX)
                        .child(main_workspace),
                )
                .child(
                    resizable_panel()
                        .size(px(240.))
                        .size_range(px(120.)..px(620.))
                        .child(div().size_full().overflow_hidden().child(term_panel)),
                )
                .into_any_element()
        }
        (CodeTerminalMode::DockedBottom, false) => {
            let bar = render_code_terminal_collapsed_bar(app, ws_id, &theme, cx);
            v_flex()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .bg(theme.background)
                .child(div().flex_1().overflow_hidden().child(main_workspace))
                .child(bar)
                .into_any_element()
        }
        (CodeTerminalMode::FloatingCorner, true) => {
            let (fw, fh) = app.floating_term_size;
            let (off_r, off_b) = app.floating_term_offset;
            let term_panel = render_code_embedded_terminal(app, ws_id, true, &theme, window, cx);
            let hover_grip = theme.primary;
            let floating = div()
                .id("code-floating-terminal")
                .absolute()
                .right(px(off_r))
                .bottom(px(off_b))
                .w(px(fw))
                .h(px(fh))
                .rounded_lg()
                .overflow_hidden()
                .border_1()
                .border_color(theme.primary.opacity(0.55))
                .bg(ui_tokens::terminal_canvas_bg())
                .shadow_xl()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(term_panel)
                .child(
                    div()
                        .id("code-floating-term-resize")
                        .absolute()
                        .left(px(2.))
                        .top(px(2.))
                        .w(px(14.))
                        .h(px(14.))
                        .rounded_tl(px(6.))
                        .border_l_2()
                        .border_t_2()
                        .border_color(
                            ui_tokens::UiTokens::from_theme(&theme)
                                .terminal
                                .fg_muted
                                .opacity(0.65),
                        )
                        .cursor(CursorStyle::ResizeUpLeftDownRight)
                        .hover(move |s| s.border_color(hover_grip))
                        .tooltip(|window, cx| {
                            Tooltip::new("拖拽向左上调整悬浮终端大小").build(window, cx)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.begin_floating_term_resize(ev.position);
                            }),
                        ),
                );
            div()
                .relative()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .child(main_workspace)
                .child(floating)
                .into_any_element()
        }
        (CodeTerminalMode::FloatingCorner, false) => {
            let pill = render_code_terminal_floating_pill(app, ws_id, &theme, cx);
            div()
                .relative()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .child(main_workspace)
                .child(pill)
                .into_any_element()
        }
    }
}

/// 专用于深色伴随终端顶栏的高对比度按钮（保证在浅色/深色应用主题下无需悬停即可清晰辨认）
fn render_dark_term_btn(
    id: &'static str,
    icon: LucideIcon,
    label: Option<&'static str>,
    tip: &'static str,
    on_click: impl Fn(&mut ArbiterApp, &ClickEvent, &mut Window, &mut Context<ArbiterApp>) + 'static,
    cx: &mut Context<ArbiterApp>,
) -> Stateful<Div> {
    let term_pal = ui_tokens::UiTokens::from_theme(cx.theme()).terminal;
    h_flex()
        .id(id)
        .h(px(21.))
        .px(if label.is_some() { px(7.) } else { px(5.) })
        .gap_1()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .cursor_pointer()
        .bg(term_pal.btn_bg)
        .border_1()
        .border_color(term_pal.pane_border)
        .text_color(term_pal.fg_primary)
        .hover(move |s| {
            s.bg(term_pal.btn_hover_bg)
                .border_color(term_pal.pane_active_border)
                .text_color(term_pal.fg_primary)
        })
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(Icon::new(icon).size(px(11.)))
        .when_some(label, |el, txt| {
            el.child(div().text_xs().font_weight(FontWeight::MEDIUM).child(txt))
        })
        .on_click(cx.listener(on_click))
}

/// 渲染文件视图伴随终端面板（支持底栏停靠与自由拖拽悬浮窗复用同一 TerminalView 实例）
fn render_code_embedded_terminal(
    app: &mut ArbiterApp,
    ws_id: WorkspaceId,
    is_floating: bool,
    theme: &Theme,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let term_pal = ui_tokens::UiTokens::from_theme(theme).terminal;
    let terms = app.hub.workspace_terminals(ws_id);
    if app.active_terminal.is_none()
        && let Some(first) = terms.first()
    {
        app.activate_workspace_terminal(ws_id, Some(first.agent_name.clone()));
    }
    let cur_term = app
        .active_terminal
        .as_deref()
        .and_then(|name| terms.iter().find(|t| t.agent_name == name))
        .or_else(|| terms.first())
        .cloned();
    if let Some(ct) = &cur_term
        && app.code_term_last_scrolled.as_ref() != Some(&(ws_id, ct.agent_name.clone()))
        && let Some(active_idx) = terms.iter().position(|t| t.agent_name == ct.agent_name)
    {
        app.code_term_tabs_scroll.scroll_to_item(active_idx);
        app.code_term_last_scrolled = Some((ws_id, ct.agent_name.clone()));
    }
    let has_providers = !app.plugin_host.available_providers().is_empty();
    let tab_max_w = if is_floating || terms.len() > 3 {
        px(110.)
    } else {
        px(140.)
    };

    let mut term_tabs = h_flex()
        .id("code-term-tab-strip")
        .flex_1()
        .min_w(px(0.))
        .gap_1()
        .items_center()
        .overflow_x_scroll()
        .track_scroll(&app.code_term_tabs_scroll)
        .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
            let (dx, dy) = match event.delta {
                ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
                ScrollDelta::Lines(p) => (p.x * 28.0, p.y * 28.0),
            };
            if dx.abs() < 0.5 && dy.abs() > 0.1 {
                let max_x = this.code_term_tabs_scroll.max_offset().x;
                if max_x > px(0.) {
                    let cur = this.code_term_tabs_scroll.offset();
                    let next_x = (cur.x + px(dy)).clamp(-max_x, px(0.));
                    if next_x != cur.x {
                        this.code_term_tabs_scroll.set_offset(point(next_x, cur.y));
                        cx.stop_propagation();
                        cx.notify();
                    }
                }
            }
        }));

    if terms.is_empty() {
        term_tabs = term_tabs.child(
            div()
                .text_xs()
                .text_color(term_pal.fg_secondary)
                .child("暂无运行终端"),
        );
    } else {
        for (idx, t) in terms.iter().enumerate() {
            let is_cur = cur_term
                .as_ref()
                .is_some_and(|c| c.agent_name == t.agent_name);
            let dot = ui_tokens::agent_state_color(t.agent_state(), theme);
            let title = t.display_title();
            let aname = t.agent_name.clone();
            let aname_tip = format!("{title} (@{aname})");
            term_tabs = term_tabs.child(
                h_flex()
                    .id(SharedString::from(format!("code-term-tab-{idx}")))
                    .h(px(22.))
                    .px_2()
                    .gap_1p5()
                    .flex_shrink_0()
                    .items_center()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .bg(if is_cur {
                        term_pal.btn_hover_bg
                    } else {
                        transparent_black()
                    })
                    .hover(move |s| s.bg(term_pal.btn_bg))
                    .tooltip(move |window, cx| Tooltip::new(aname_tip.clone()).build(window, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate_workspace_terminal(ws_id, Some(aname.clone()));
                        this.code_term_tabs_scroll.scroll_to_item(idx);
                        this.code_term_last_scrolled = Some((ws_id, aname.clone()));
                        let fh = this.ensure_terminal_focus_handle(ws_id, &aname, cx);
                        fh.focus(window, cx);
                        cx.notify();
                    }))
                    .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(dot))
                    .child(
                        div()
                            .max_w(tab_max_w)
                            .truncate()
                            .text_xs()
                            .font_weight(if is_cur {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_cur {
                                term_pal.fg_primary
                            } else {
                                term_pal.fg_secondary
                            })
                            .child(title),
                    ),
            );
        }
    }

    let session_picker = if terms.len() > 1 {
        let picker_items: Vec<(usize, String, String, bool)> = terms
            .iter()
            .enumerate()
            .map(|(idx, t)| {
                let is_cur = cur_term
                    .as_ref()
                    .is_some_and(|c| c.agent_name == t.agent_name);
                (idx, t.agent_name.clone(), t.display_title(), is_cur)
            })
            .collect();
        let app_weak_picker = cx.weak_entity();
        Some(
            div()
                .flex_shrink_0()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Button::new("code-term-all-sessions")
                        .secondary()
                        .with_size(Size::XSmall)
                        .label(format!("{} ▾", terms.len()))
                        .tooltip(format!("切换全部运行中会话（共 {} 个）", terms.len()))
                        .dropdown_menu(move |mut menu, _, _| {
                            for (idx, aname, title, is_cur) in &picker_items {
                                let idx = *idx;
                                let name = aname.clone();
                                let w = app_weak_picker.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(format!("{title} (@{aname})"))
                                        .checked(*is_cur)
                                        .on_click(move |_, window, cx| {
                                            if let Some(ent) = w.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    this.activate_workspace_terminal(
                                                        ws_id,
                                                        Some(name.clone()),
                                                    );
                                                    this.code_term_tabs_scroll.scroll_to_item(idx);
                                                    this.code_term_last_scrolled =
                                                        Some((ws_id, name.clone()));
                                                    let fh = this.ensure_terminal_focus_handle(
                                                        ws_id, &name, cx,
                                                    );
                                                    fh.focus(window, cx);
                                                    cx.notify();
                                                });
                                            }
                                        }),
                                );
                            }
                            menu
                        }),
                ),
        )
    } else {
        None
    };

    let mut actions_row = h_flex().flex_shrink_0().gap_1().items_center();
    if has_providers {
        actions_row = actions_row.child(render_dark_term_btn(
            "code-term-spawn-agent",
            LucideIcon::Plus,
            Some("Agent"),
            "新建默认 Agent 会话",
            |this, _, window, cx| this.spawn_terminal_auto(None, window, cx),
            cx,
        ));
    }
    actions_row = actions_row
        .child(render_dark_term_btn(
            "code-term-spawn-shell",
            LucideIcon::SquareTerminal,
            Some("终端"),
            "打开新 Shell 终端",
            |this, _, window, cx| this.spawn_shell_terminal(window, cx),
            cx,
        ))
        .child(if is_floating {
            render_dark_term_btn(
                "code-term-mode-dock",
                LucideIcon::ArrowDownToLine,
                Some("停靠"),
                "停靠到底部终端栏",
                |this, _, _, cx| {
                    this.code_terminal_mode = CodeTerminalMode::DockedBottom;
                    cx.notify();
                },
                cx,
            )
        } else {
            render_dark_term_btn(
                "code-term-mode-float",
                LucideIcon::Layers,
                Some("悬浮"),
                "切换为可拖拽悬浮窗",
                |this, _, _, cx| {
                    this.code_terminal_mode = CodeTerminalMode::FloatingCorner;
                    cx.notify();
                },
                cx,
            )
        })
        .child(render_dark_term_btn(
            "code-term-fullscreen",
            LucideIcon::ExternalLink,
            None,
            "切换到协同终端全屏视图",
            |this, _, _, cx| {
                this.switch_main_tab(MainTab::Swarm, false, cx);
                cx.notify();
            },
            cx,
        ))
        .child(render_dark_term_btn(
            "code-term-collapse",
            LucideIcon::ChevronDown,
            None,
            "收起终端面板",
            |this, _, _, cx| {
                this.code_terminal_open = false;
                cx.notify();
            },
            cx,
        ));

    let mut header = h_flex()
        .id("code-term-header")
        .h(px(30.))
        .px_2p5()
        .gap_1p5()
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .bg(ui_tokens::terminal_pane_header_bg())
        .border_b_1()
        .border_color(ui_tokens::terminal_pane_border());
    if is_floating {
        header = header
            .pl_5()
            .cursor(CursorStyle::OpenHand)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.begin_floating_term_drag(ev.position);
                }),
            )
            .child(
                Icon::new(LucideIcon::GripHorizontal)
                    .size(px(12.))
                    .text_color(term_pal.fg_secondary),
            );
    }
    let header = header
        .child(term_tabs)
        .when_some(session_picker, |el, p| el.child(p))
        .child(actions_row);

    let body = if let Some(term) = cur_term {
        let agent_name = term.agent_name.clone();
        let term_view = app.ensure_terminal_view(ws_id, &term, cx);
        let fh = term_view.read(cx).focus_handle.clone();
        term.set_focused(window.is_window_active() && fh.is_focused(window));
        div()
            .id("code-embedded-term-canvas")
            .flex_1()
            .size_full()
            .overflow_hidden()
            .bg(term_pal.canvas_bg)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.activate_workspace_terminal(ws_id, Some(agent_name.clone()));
                    fh.focus(window, cx);
                    cx.notify();
                }),
            )
            .child(term_view)
            .into_any_element()
    } else {
        v_flex()
            .flex_1()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .bg(term_pal.canvas_bg)
            .child(
                div()
                    .text_xs()
                    .text_color(term_pal.fg_muted)
                    .child("当前工作区暂无运行中的终端"),
            )
            .child(
                h_flex()
                    .gap_2()
                    .when(has_providers, |el| {
                        el.child(
                            Button::new("code-empty-spawn-agent")
                                .primary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Plus)
                                .label("新建 Agent")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.spawn_terminal_auto(None, window, cx);
                                })),
                        )
                    })
                    .child(render_dark_term_btn(
                        "code-empty-spawn-shell",
                        LucideIcon::SquareTerminal,
                        Some("打开终端"),
                        "打开新 Shell 终端",
                        |this, _, window, cx| this.spawn_shell_terminal(window, cx),
                        cx,
                    )),
            )
            .into_any_element()
    };

    v_flex()
        .size_full()
        .overflow_hidden()
        .bg(ui_tokens::terminal_canvas_bg())
        .child(header)
        .child(body)
        .into_any_element()
}

fn render_code_terminal_collapsed_bar(
    app: &ArbiterApp,
    ws_id: WorkspaceId,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let terms = app.hub.workspace_terminals(ws_id);
    let cur = app
        .active_terminal
        .as_deref()
        .and_then(|n| terms.iter().find(|t| t.agent_name == n))
        .or_else(|| terms.first());
    let (dot, summary) = if let Some(t) = cur {
        (
            ui_tokens::agent_state_color(t.agent_state(), theme),
            format!("终端 · {} (@{})", t.display_title(), t.agent_name),
        )
    } else {
        (theme.muted_foreground, "终端 · 暂无运行终端".to_string())
    };

    h_flex()
        .h(px(26.))
        .px_3()
        .gap_2()
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .bg(theme.sidebar)
        .border_t_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .id("code-term-collapsed-expand")
                .flex_1()
                .min_w(px(0.))
                .gap_1p5()
                .items_center()
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.code_terminal_open = true;
                    cx.notify();
                }))
                .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(dot))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_xs()
                        .whitespace_nowrap()
                        .text_color(theme.foreground)
                        .truncate()
                        .child(summary),
                ),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .gap_1()
                .items_center()
                .child(
                    Button::new("code-bar-to-float")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Layers)
                        .label("悬浮")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.code_terminal_mode = CodeTerminalMode::FloatingCorner;
                            this.code_terminal_open = true;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("code-bar-expand")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::ArrowUpFromLine)
                        .label("展开终端")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.code_terminal_open = true;
                            cx.notify();
                        })),
                ),
        )
        .into_any_element()
}

fn render_code_terminal_floating_pill(
    app: &ArbiterApp,
    ws_id: WorkspaceId,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let terms = app.hub.workspace_terminals(ws_id);
    let cur = app
        .active_terminal
        .as_deref()
        .and_then(|n| terms.iter().find(|t| t.agent_name == n))
        .or_else(|| terms.first());
    let (dot, label) = if let Some(t) = cur {
        (
            ui_tokens::agent_state_color(t.agent_state(), theme),
            format!("终端 · @{}", t.agent_name),
        )
    } else {
        (theme.muted_foreground, "打开终端".to_string())
    };
    let (off_r, off_b) = app.floating_term_offset;

    h_flex()
        .id("code-floating-term-pill")
        .absolute()
        .right(px(off_r))
        .bottom(px(off_b))
        .h(px(30.))
        .px_2p5()
        .gap_1p5()
        .items_center()
        .rounded_full()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_lg()
        .cursor_pointer()
        .occlude()
        .hover(|s| s.bg(theme.accent))
        .tooltip(|window, cx| {
            Tooltip::new("单击展开悬浮终端 · 按住可自由拖拽位置").build(window, cx)
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.suppress_next_pill_click = false;
                this.begin_floating_term_drag(ev.position);
            }),
        )
        .on_click(cx.listener(|this, _, _, cx| {
            if this.suppress_next_pill_click {
                this.suppress_next_pill_click = false;
                return;
            }
            this.code_terminal_open = true;
            cx.notify();
        }))
        .child(
            Icon::new(LucideIcon::GripVertical)
                .size(px(11.))
                .text_color(theme.muted_foreground.opacity(0.65)),
        )
        .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(dot))
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .child(label),
        )
        .child(
            Icon::new(LucideIcon::ArrowUpFromLine)
                .size(px(12.))
                .text_color(theme.muted_foreground),
        )
        .into_any_element()
}

fn file_find_opt_btn(
    id: &'static str,
    label: &'static str,
    tip: &'static str,
    active: bool,
    theme: &Theme,
    on_click: impl Fn(&mut ArbiterApp, &ClickEvent, &mut Window, &mut Context<ArbiterApp>) + 'static,
    cx: &mut Context<ArbiterApp>,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(px(22.))
        .px_1p5()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .cursor_pointer()
        .border_1()
        .border_color(if active { theme.primary } else { theme.border })
        .bg(if active {
            theme.primary.opacity(0.14)
        } else {
            theme.background
        })
        .text_xs()
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .text_color(if active {
            theme.primary
        } else {
            theme.muted_foreground
        })
        .hover(|s| s.bg(theme.accent))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .on_click(cx.listener(on_click))
        .child(label)
}

/// 渲染文件内查找与替换工具条（支持大小写、全词、正则表达式、单处替换、全部替换与只读解锁）
fn render_in_file_find_replace_bar(
    app: &ArbiterApp,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let total = app.file_find_matches.len();
    let has_matches = total > 0;
    let count_text = if let Some(err) = &app.file_find_error {
        err.clone()
    } else if app.file_find_input.read(cx).value().is_empty() {
        "输入关键词".to_string()
    } else if total == 0 {
        "0 / 0".to_string()
    } else {
        let cur = (app.file_find_active_idx + 1).min(total);
        format!("{cur} / {total}")
    };

    let mut bar = v_flex()
        .px_2p5()
        .py_1p5()
        .gap_1p5()
        .flex_shrink_0()
        .bg(theme.sidebar)
        .border_b_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .gap_1p5()
                .items_center()
                .child(
                    Button::new("file-find-toggle-replace")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(if app.file_replace_open {
                            LucideIcon::ChevronDown
                        } else {
                            LucideIcon::ChevronRight
                        })
                        .tooltip("展开/收起替换行")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.file_replace_open = !this.file_replace_open;
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .w(px(260.))
                        .child(Input::new(&app.file_find_input).small()),
                )
                .child(file_find_opt_btn(
                    "file-find-opt-case",
                    "Aa",
                    "区分大小写",
                    app.file_find_case_sensitive,
                    theme,
                    |this, _, window, cx| {
                        this.file_find_case_sensitive = !this.file_find_case_sensitive;
                        this.recompute_file_find_matches(true, window, cx);
                    },
                    cx,
                ))
                .child(file_find_opt_btn(
                    "file-find-opt-word",
                    "ab",
                    "全词匹配",
                    app.file_find_whole_word,
                    theme,
                    |this, _, window, cx| {
                        this.file_find_whole_word = !this.file_find_whole_word;
                        this.recompute_file_find_matches(true, window, cx);
                    },
                    cx,
                ))
                .child(file_find_opt_btn(
                    "file-find-opt-regex",
                    ".*",
                    "正则表达式（替换框支持 $1 捕获组）",
                    app.file_find_use_regex,
                    theme,
                    |this, _, window, cx| {
                        this.file_find_use_regex = !this.file_find_use_regex;
                        this.recompute_file_find_matches(true, window, cx);
                    },
                    cx,
                ))
                .child(
                    div()
                        .min_w(px(62.))
                        .max_w(px(220.))
                        .text_xs()
                        .font_family("Menlo")
                        .text_color(if app.file_find_error.is_some() {
                            ui_tokens::semantic_danger(theme)
                        } else if has_matches {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        })
                        .truncate()
                        .child(count_text),
                )
                .child(
                    Button::new("file-find-prev")
                        .ghost()
                        .with_size(Size::XSmall)
                        .disabled(!has_matches)
                        .icon(LucideIcon::ChevronLeft)
                        .tooltip("上一处匹配 (Shift+Enter)")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.step_file_find_match(-1, window, cx);
                        })),
                )
                .child(
                    Button::new("file-find-next")
                        .ghost()
                        .with_size(Size::XSmall)
                        .disabled(!has_matches)
                        .icon(LucideIcon::ChevronRight)
                        .tooltip("下一处匹配 (Enter)")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.step_file_find_match(1, window, cx);
                        })),
                )
                .child(div().flex_1())
                .child(
                    Button::new("file-find-close")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .tooltip("关闭查找替换 (Esc)")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_file_find_bar(window, cx);
                        })),
                ),
        );

    if app.file_replace_open {
        bar = bar.child(
            h_flex()
                .gap_1p5()
                .items_center()
                .pl(px(28.))
                .child(
                    div()
                        .w(px(260.))
                        .child(Input::new(&app.file_replace_input).small()),
                )
                .when(app.current_file_readonly, |el| {
                    el.child(
                        Button::new("file-replace-unlock")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::LockOpen)
                            .label("解锁只读后可替换")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.unlock_current_file_for_edit(window, cx);
                            })),
                    )
                })
                .when(!app.current_file_readonly, |el| {
                    el.child(
                        Button::new("file-replace-single")
                            .secondary()
                            .with_size(Size::XSmall)
                            .disabled(!has_matches)
                            .icon(LucideIcon::Replace)
                            .label("单个替换")
                            .tooltip("替换当前高亮匹配项并跳到下一处 (Enter)")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.replace_current_in_file_match(window, cx);
                            })),
                    )
                    .child(
                        Button::new("file-replace-all")
                            .primary()
                            .with_size(Size::XSmall)
                            .disabled(!has_matches)
                            .icon(LucideIcon::ReplaceAll)
                            .label("全部替换")
                            .tooltip("替换当前文件全部匹配项")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.replace_all_in_file_matches(window, cx);
                            })),
                    )
                }),
        );
    }

    bar.into_any_element()
}

/// 公共右侧代码阅读/编辑区（含标签栏、可选内嵌工具条、源码/预览/分栏画布、引用面板与协同批注栏）
pub(crate) fn render_code_editor_workspace(
    app: &mut ArbiterApp,
    empty_hint: &'static str,
    show_inline_bar: bool,
    theme: &Theme,
    _window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let mut right = v_flex().relative().size_full().overflow_hidden();
    if !app.open_files.is_empty() {
        right = right.child(render_open_files_bar(app, theme, cx));
    }
    if show_inline_bar && let Some(cur_path) = app.current_file.clone() {
        let is_text_file = app.current_file_kind == OpenFileKind::Text;
        let cur_dirty = app.open_files.iter().any(|t| t.path == cur_path && t.dirty);
        let (rn, rel) = app.workspace_relative_path(&cur_path);
        let title_str = if rn == "workspace" {
            cur_path.display().to_string()
        } else {
            format!("{rn}/{rel}")
        };
        right = right.child(
            h_flex()
                .h(px(30.))
                .px_2p5()
                .gap_1p5()
                .flex_shrink_0()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(theme.border)
                .bg(theme.sidebar)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_xs()
                        .text_color(if is_text_file && app.current_file_readonly {
                            ui_tokens::semantic_warning(theme)
                        } else {
                            theme.foreground
                        })
                        .truncate()
                        .child(if is_text_file && app.current_file_readonly {
                            format!("{title_str} [只读]")
                        } else {
                            title_str
                        }),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .flex_shrink_0()
                        .items_center()
                        .when(is_text_file && app.current_file_readonly, |el| {
                            el.child(
                                Button::new("inline-unlock-ro")
                                    .secondary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::LockOpen)
                                    .label("解锁编辑")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.unlock_current_file_for_edit(window, cx);
                                    })),
                            )
                        })
                        .when(is_text_file, |el| {
                            el.child(
                                Button::new("inline-find-replace")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Replace)
                                    .label("查找替换")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.trigger_editor_find_or_replace(true, window, cx);
                                    })),
                            )
                        })
                        .when(is_text_file && !app.current_file_readonly, |el| {
                            let btn = Button::new("inline-save-file")
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Save)
                                .label(if cur_dirty { "保存 *" } else { "保存" });
                            let btn = if cur_dirty {
                                btn.primary()
                            } else {
                                btn.secondary()
                            };
                            el.child(btn.on_click(cx.listener(|this, _, _, cx| {
                                this.save_current_code_file(cx);
                            })))
                        })
                        .when(is_text_file, |el| {
                            let auto_btn = Button::new("inline-auto-save-toggle")
                                .with_size(Size::XSmall)
                                .label(if app.editor_auto_save {
                                    "自动保存"
                                } else {
                                    "手动保存"
                                })
                                .tooltip("点击切换编辑自动保存");
                            let auto_btn = if app.editor_auto_save {
                                auto_btn.secondary()
                            } else {
                                auto_btn.ghost()
                            };
                            el.child(auto_btn.on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_editor_auto_save(cx);
                            })))
                        }),
                ),
        );
    }

    if app.file_find_open
        && app.current_file.is_some()
        && app.current_file_kind == OpenFileKind::Text
    {
        right = right.child(render_in_file_find_replace_bar(app, theme, cx));
    }

    let main_content_box: AnyElement = match app.current_file.clone() {
        None => v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .bg(theme.background)
            .child(ui_tokens::empty_state_view(
                LucideIcon::FileCode,
                empty_hint,
                "",
                theme,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("empty-new-file-btn")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::FilePlus)
                            .label("新建文件")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.begin_inline_create(None, false, window, cx);
                            })),
                    )
                    .child(
                        Button::new("empty-search-replace-btn")
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Search)
                            .label("全局搜索与替换")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_workspace_search_replace(window, cx);
                            })),
                    ),
            )
            .into_any_element(),
        Some(cur_path) => match app.current_file_kind {
            OpenFileKind::Image { byte_size } => {
                let fname = cur_path
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| cur_path.display().to_string());
                v_flex()
                    .size_full()
                    .overflow_hidden()
                    .p_4()
                    .gap_2()
                    .items_center()
                    .justify_center()
                    .bg(theme.background)
                    .child(
                        div()
                            .flex_1()
                            .w_full()
                            .min_h(px(0.))
                            .p_3()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.secondary.opacity(0.35))
                            .flex()
                            .items_center()
                            .justify_center()
                            .overflow_hidden()
                            .child(
                                img(ImageSource::from(cur_path.clone()))
                                    .id(SharedString::from(format!(
                                        "code-img-preview-{}",
                                        cur_path.display()
                                    )))
                                    .size_full()
                                    .object_fit(ObjectFit::Contain),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{} · {}", fname, format_bytes_human(byte_size))),
                    )
                    .into_any_element()
            }
            OpenFileKind::Binary { byte_size } => {
                let fname = cur_path
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| cur_path.display().to_string());
                let p_open = cur_path.clone();
                let p_dir = cur_path;
                v_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .p_6()
                    .bg(theme.background)
                    .child(
                        Icon::new(LucideIcon::FileCode)
                            .size(px(32.))
                            .text_color(theme.muted_foreground.opacity(0.55)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(fname),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "二进制或非 UTF-8 文件 · {}",
                                format_bytes_human(byte_size)
                            )),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Button::new("code-binary-open-default")
                                    .secondary()
                                    .with_size(Size::Small)
                                    .icon(LucideIcon::ExternalLink)
                                    .label("默认应用打开")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_path_in_os(&p_open, cx);
                                    })),
                            )
                            .child(
                                Button::new("code-binary-open-dir")
                                    .ghost()
                                    .with_size(Size::Small)
                                    .icon(LucideIcon::FolderOpen)
                                    .label("打开所在目录")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let target = p_dir.parent().unwrap_or(&p_dir);
                                        this.open_path_in_os(target, cx);
                                    })),
                            ),
                    )
                    .into_any_element()
            }
            OpenFileKind::Text => {
                let editor_box = v_flex()
                    .size_full()
                    .overflow_hidden()
                    .p_1()
                    .child(h_flex().gap_2().pb_1()
                        .child(Button::new("code-review-current-line").ghost().with_size(Size::XSmall).label("批注当前行")
                            .on_click(cx.listener(|app, _, window, cx| {
                                let row = app.code_editor.read(cx).cursor_position().line as usize;
                                app.review_code_line(row, window, cx);
                            })))
                        .child(Button::new("code-review-drafts").ghost().with_size(Size::XSmall).label("评审草稿")
                            .on_click(cx.listener(|app, _, window, cx| { app.open_inline_reviews(window, cx); })))
                        .child(Button::new("code-side-chat").ghost().with_size(Size::XSmall).label("选区旁聊")
                            .on_click(cx.listener(|app, _, window, cx| app.open_code_side_chat(window, cx)))))
                    .child(div().flex_1().min_h(px(0.))
                        .on_mouse_down(MouseButton::Left, cx.listener(|app, event: &MouseDownEvent, window, cx| {
                            if event.click_count != 1 || event.modifiers.modified() {
                                return;
                            }
                            let editor = app.code_editor.read(cx);
                            let bounds = editor.input_bounds();
                            let Some(gutter_width) = editor.text_origin_offset() else { return };
                            if !bounds.contains(&event.position)
                                || event.position.x >= bounds.left() + gutter_width
                            {
                                return;
                            }
                            let Some(line_height) = editor.line_height() else { return };
                            let display_y = event.position.y - bounds.top() - editor.scroll_offset().y;
                            let display_row = (display_y / line_height).floor() as usize;
                            let map = editor.display_map();
                            if display_row < map.display_row_count() {
                                let row = map.display_row_to_buffer_line(display_row);
                                if map.buffer_line_to_display_row(row) == display_row {
                                    app.review_code_line(row, window, cx);
                                }
                            }
                        }))
                        .child(Editor::new(&app.code_editor).h(gpui::relative(1.0))));

                match doc_preview_kind(&cur_path) {
                    Some(pkind) if app.doc_view_mode != DocViewMode::Source => {
                        let source = app.code_editor.read(cx).value().to_string();
                        let preview_box =
                            render_doc_preview_pane(&cur_path, pkind, source, theme, cx);
                        if app.doc_view_mode == DocViewMode::Split {
                            h_resizable("code-doc-preview-split")
                                .child(
                                    resizable_panel()
                                        .size_range(px(200.)..Pixels::MAX)
                                        .child(editor_box),
                                )
                                .child(
                                    resizable_panel()
                                        .size_range(px(200.)..Pixels::MAX)
                                        .child(preview_box),
                                )
                                .into_any_element()
                        } else {
                            preview_box.into_any_element()
                        }
                    }
                    _ => editor_box.into_any_element(),
                }
            }
        },
    };

    right = right.child(
        div()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .child(main_content_box),
    );

    if app.current_file.is_some()
        && app.current_file_kind == OpenFileKind::Text
        && let Some(ws_id) = app.active_workspace_id
    {
        right = right.child(
            h_flex()
                .px_3()
                .py_1p5()
                .gap_2()
                .items_center()
                .border_t_1()
                .border_color(theme.border)
                .bg(theme.sidebar)
                .child(render_review_target_picker(
                    "code-target-picker",
                    ws_id,
                    app,
                    cx,
                ))
                .child(
                    div()
                        .flex_1()
                        .child(Input::new(&app.code_comment_input).small()),
                )
                .child(
                    Button::new("code-send-comment")
                        .primary()
                        .with_size(Size::Small)
                        .icon(LucideIcon::SendHorizontal)
                        .label("发送")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.send_code_review_comment(window, cx);
                        })),
                ),
        );
    }

    right.into_any_element()
}

impl ArbiterApp {
    fn review_code_line(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(workspace_id), Some(path)) = (self.active_workspace_id, &self.current_file) else {
            return;
        };
        let (repo, rel_path) = self.workspace_relative_path(path);
        let text = self.code_editor.read(cx).value();
        let Some(line) = text.split('\n').nth(row) else { return };
        self.begin_inline_review(
            crate::state::InlineReviewDraft {
                id: uuid::Uuid::new_v4(),
                workspace_id,
                repo,
                rel_path,
                start_line: row + 1,
                end_line: row + 1,
                snippet: line.trim_end_matches('\r').to_owned(),
                comment: String::new(),
                created_at_unix: crate::state::orca_now(),
                diff_origin: None,
            },
            "",
            window,
            cx,
        );
    }

    pub(crate) fn open_code_side_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.code_editor.read(cx);
        let selected = editor.selected_text().to_string();
        if selected.trim().is_empty() { return; }
        let text = editor.value();
        let selection = editor.selected_range();
        let start = text[..selection.start].rmatch_indices('\n').nth(20).map_or(0, |(i, _)| i + 1);
        let end = text[selection.end..].match_indices('\n').nth(20).map_or(text.len(), |(i, _)| selection.end + i);
        let context = text[start..end].to_owned();
        self.open_side_chat(self.active_side_chat_target(), selected, context, window, cx);
    }
}

fn read_filtered_entries(dir: &Path) -> Vec<(bool, String, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if matches!(
            name.as_str(),
            ".git" | ".worktrees" | "target" | "node_modules" | "dist" | "build" | ".DS_Store"
        ) {
            continue;
        }
        let path = entry.path();
        items.push((path.is_dir(), name, path));
    }
    items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    items
}

/// 折叠仅包含单个子目录的连续目录链（如 src/main/java/com），避免深层包路径层层点击和横向截断
fn compact_single_dir_chain(start_path: PathBuf, start_name: String) -> (String, PathBuf) {
    if arbiter_workspace::is_protected_home_subdir(&start_path) {
        return (start_name, start_path);
    }
    let mut display = start_name;
    let mut cur_path = start_path;
    for _ in 0..10 {
        let children = read_filtered_entries(&cur_path);
        if children.len() == 1 && children[0].0 {
            if arbiter_workspace::is_protected_home_subdir(&children[0].2) {
                break;
            }
            display.push('/');
            display.push_str(&children[0].1);
            cur_path = children[0].2.clone();
        } else {
            break;
        }
    }
    (display, cur_path)
}

fn render_inline_create_row(
    ic: &InlineCreateState,
    depth: usize,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let indent = px((depth as f32) * 12.0 + 4.0) + px(14.);
    let icon = if ic.is_dir {
        LucideIcon::FolderPlus
    } else {
        LucideIcon::FilePlus
    };
    let tokens = ui_tokens::UiTokens::from_theme(theme);

    v_flex()
        .id("code-tree-inline-create-row")
        .w_full()
        .flex_shrink_0()
        .pl(indent)
        .pr_1p5()
        .py_0p5()
        .gap_0p5()
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
            if event.keystroke.key == "escape" {
                this.cancel_inline_create(cx);
                cx.stop_propagation();
            }
        }))
        .child(
            h_flex()
                .w_full()
                .min_h(px(ui_tokens::TREE_ROW_H))
                .items_center()
                .gap_1()
                .child(Icon::new(icon).size(px(13.)).text_color(theme.primary))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(Input::new(&ic.input).small()),
                ),
        )
        .when_some(ic.error_msg.clone(), |el, err| {
            el.child(
                div()
                    .pl(px(17.))
                    .text_xs()
                    .text_color(tokens.danger.fg)
                    .child(err),
            )
        })
        .into_any_element()
}

fn render_dir_nodes(
    mut parent: Stateful<Div>,
    dir: &Path,
    depth: usize,
    readonly: bool,
    explicit_repo_root: Option<&Path>,
    app: &ArbiterApp,
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> Stateful<Div> {
    let items = read_filtered_entries(dir);
    let indent = px((depth as f32) * 12.0 + 4.0);
    let app_weak = cx.weak_entity();
    for (is_dir, name, path) in items {
        if is_dir {
            let (display_name, target_path) = if arbiter_workspace::is_protected_home_subdir(&path)
            {
                (name, path)
            } else {
                compact_single_dir_chain(path, name)
            };
            let expanded = app.expanded_dirs.contains(&target_path);
            let is_dir_selected = app
                .selected_tree_target
                .as_ref()
                .is_some_and(|(p, is_d)| *is_d && p == &target_path);
            let p_click = target_path.clone();
            let p_ctx = target_path.clone();
            let repo_root_ctx = explicit_repo_root.map(Path::to_path_buf);
            let can_del_dir = !readonly && app.can_delete_workspace_path(&target_path).is_ok();
            let weak_dir = app_weak.clone();
            let dir_tip = display_name.clone();
            let dir_group = SharedString::from(format!("dir-row-{}", target_path.display()));
            parent = parent.child(
                h_flex()
                    .id(SharedString::from(format!("dir-{}", target_path.display())))
                    .group(dir_group.clone())
                    .w_full()
                    .h(px(24.))
                    .flex_shrink_0()
                    .items_center()
                    .gap_1p5()
                    .pl(indent)
                    .pr_1p5()
                    .rounded_sm()
                    .cursor_pointer()
                    .when(is_dir_selected, |el| el.bg(theme.accent.opacity(0.35)))
                    .hover(|s| s.bg(theme.accent.opacity(0.45)))
                    .tooltip(move |window, cx| Tooltip::new(dir_tip.clone()).build(window, cx))
                    .child(
                        Icon::new(if expanded {
                            LucideIcon::ChevronDown
                        } else {
                            LucideIcon::ChevronRight
                        })
                        .size(px(12.))
                        .text_color(theme.muted_foreground),
                    )
                    .child(
                        Icon::new(if expanded {
                            LucideIcon::FolderOpen
                        } else {
                            LucideIcon::Folder
                        })
                        .size(px(13.))
                        .text_color(theme.primary.opacity(0.8)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .truncate()
                            .child(display_name),
                    )
                    .when(!readonly, |el| {
                        let p_nf = target_path.clone();
                        let p_nd = target_path.clone();
                        let p_del = target_path.clone();
                        let tokens = ui_tokens::UiTokens::from_theme(theme);
                        el.child(
                            h_flex()
                                .gap(px(2.))
                                .items_center()
                                .opacity(0.0)
                                .group_hover(dir_group, |s| s.opacity(1.0))
                                .child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "dir-add-file-{}",
                                            p_nf.display()
                                        )))
                                        .w(px(16.))
                                        .h(px(16.))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(4.))
                                        .text_color(theme.muted_foreground.opacity(0.75))
                                        .hover(|s| s.bg(theme.accent).text_color(theme.foreground))
                                        .tooltip(|window, cx| {
                                            Tooltip::new("在此目录新建文件").build(window, cx)
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.begin_inline_create(
                                                Some(p_nf.clone()),
                                                false,
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(Icon::new(LucideIcon::FilePlus).size(px(11.))),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "dir-add-dir-{}",
                                            p_nd.display()
                                        )))
                                        .w(px(16.))
                                        .h(px(16.))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(4.))
                                        .text_color(theme.muted_foreground.opacity(0.75))
                                        .hover(|s| s.bg(theme.accent).text_color(theme.foreground))
                                        .tooltip(|window, cx| {
                                            Tooltip::new("在此目录新建目录").build(window, cx)
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.begin_inline_create(
                                                Some(p_nd.clone()),
                                                true,
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(Icon::new(LucideIcon::FolderPlus).size(px(11.))),
                                )
                                .when(can_del_dir, |row| {
                                    row.child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "dir-del-{}",
                                                p_del.display()
                                            )))
                                            .w(px(16.))
                                            .h(px(16.))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(4.))
                                            .text_color(theme.muted_foreground.opacity(0.75))
                                            .hover(move |s| {
                                                s.bg(tokens.danger.bg).text_color(tokens.danger.fg)
                                            })
                                            .tooltip(|window, cx| {
                                                Tooltip::new("删除目录").build(window, cx)
                                            })
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation()
                                            })
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.request_delete_workspace_path(
                                                    p_del.clone(),
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .child(Icon::new(LucideIcon::Trash).size(px(10.))),
                                    )
                                }),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.selected_tree_dir = Some(p_click.clone());
                        this.selected_tree_target = Some((p_click.clone(), true));
                        this.global_canvas_focus.focus(window, cx);
                        if this.expanded_dirs.contains(&p_click) {
                            this.expanded_dirs.remove(&p_click);
                        } else {
                            this.expanded_dirs.insert(p_click.clone());
                        }
                        cx.notify();
                    }))
                    .context_menu(move |menu, window, cx| {
                        let mut menu = append_copy_path_submenu(
                            menu,
                            p_ctx.clone(),
                            true,
                            repo_root_ctx.clone(),
                            weak_dir.clone(),
                            window,
                            cx,
                        );
                        menu = append_reveal_in_file_manager_item(
                            menu,
                            p_ctx.clone(),
                            true,
                            false,
                            weak_dir.clone(),
                        );
                        if !readonly {
                            let p_nf = p_ctx.clone();
                            let p_nd = p_ctx.clone();
                            let w_nf = weak_dir.clone();
                            let w_nd = weak_dir.clone();
                            menu = menu
                                .separator()
                                .item(
                                    PopupMenuItem::new("新建文件...")
                                        .icon(LucideIcon::FilePlus)
                                        .on_click(move |_, window, cx| {
                                            if let Some(ent) = w_nf.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    this.begin_inline_create(
                                                        Some(p_nf.clone()),
                                                        false,
                                                        window,
                                                        cx,
                                                    );
                                                });
                                            }
                                        }),
                                )
                                .item(
                                    PopupMenuItem::new("新建目录...")
                                        .icon(LucideIcon::FolderPlus)
                                        .on_click(move |_, window, cx| {
                                            if let Some(ent) = w_nd.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    this.begin_inline_create(
                                                        Some(p_nd.clone()),
                                                        true,
                                                        window,
                                                        cx,
                                                    );
                                                });
                                            }
                                        }),
                                );
                            if can_del_dir {
                                let p_del = p_ctx.clone();
                                let w_del = weak_dir.clone();
                                menu = menu.item(
                                    PopupMenuItem::new("删除目录")
                                        .icon(LucideIcon::Trash)
                                        .on_click(move |_, window, cx| {
                                            if let Some(ent) = w_del.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    this.request_delete_workspace_path(
                                                        p_del.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                });
                                            }
                                        }),
                                );
                            }
                        }
                        menu
                    }),
            );
            if expanded && depth < 64 {
                if !readonly
                    && let Some(ic) = app
                        .inline_create
                        .as_ref()
                        .filter(|ic| ic.parent_dir == target_path)
                {
                    parent = parent.child(render_inline_create_row(
                        ic,
                        depth + 1,
                        theme,
                        cx,
                    ));
                }
                parent = render_dir_nodes(
                    parent,
                    &target_path,
                    depth + 1,
                    readonly,
                    explicit_repo_root,
                    app,
                    theme,
                    cx,
                );
            }
        } else {
            let is_current = app.current_file.as_ref() == Some(&path);
            let p_click = path.clone();
            let p_ren = path.clone();
            let p_del = path.clone();
            let p_ctx = path.clone();
            let repo_root_ctx = explicit_repo_root.map(Path::to_path_buf);
            let can_del_file = !readonly && app.can_delete_workspace_path(&path).is_ok();
            let weak_file = app_weak.clone();
            let file_tip = name.clone();
            let name_ren = name.clone();
            let name_ren_ctx = name.clone();
            let tokens = ui_tokens::UiTokens::from_theme(theme);
            let file_group = SharedString::from(format!("tree-file-group-{}", path.display()));
            let icon_col = if is_current {
                theme.primary
            } else {
                tokens.file_icon_color(&name)
            };
            parent = parent.child(
                h_flex()
                    .id(SharedString::from(format!("file-{}", path.display())))
                    .group(file_group.clone())
                    .w_full()
                    .h(px(ui_tokens::TREE_ROW_H))
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .pl(indent + px(14.))
                    .pr_1()
                    .rounded(px(ui_tokens::RADIUS_SM))
                    .cursor_pointer()
                    .bg(if is_current {
                        tokens.row_active
                    } else {
                        theme.transparent
                    })
                    .hover(|s| {
                        if is_current {
                            s.bg(tokens.row_active)
                        } else {
                            s.bg(tokens.row_hover)
                        }
                    })
                    .tooltip(move |window, cx| Tooltip::new(file_tip.clone()).build(window, cx))
                    .child(Icon::new(LucideIcon::FileCode).size(px(13.)).text_color(icon_col))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(if is_current {
                                theme.primary
                            } else {
                                theme.foreground
                            })
                            .when(is_current, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .truncate()
                            .child(name),
                    )
                    .when(!readonly, |el| {
                        el.child(
                            h_flex()
                                .gap(px(2.))
                                .items_center()
                                .opacity(0.0)
                                .group_hover(file_group, |s| s.opacity(1.0))
                                .child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "file-ren-{}",
                                            p_ren.display()
                                        )))
                                        .w(px(16.))
                                        .h(px(16.))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(4.))
                                        .text_color(theme.muted_foreground.opacity(0.75))
                                        .hover(|s| s.bg(theme.accent).text_color(theme.foreground))
                                        .tooltip(|window, cx| {
                                            Tooltip::new("重命名文件").build(window, cx)
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.open_rename_modal(
                                                RenameTarget::File {
                                                    path: p_ren.clone(),
                                                    current_name: name_ren.clone(),
                                                },
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(Icon::new(LucideIcon::Pencil).size(px(10.))),
                                )
                                .when(can_del_file, |row| {
                                    row.child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "file-del-{}",
                                                p_del.display()
                                            )))
                                            .w(px(16.))
                                            .h(px(16.))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(4.))
                                            .text_color(theme.muted_foreground.opacity(0.75))
                                            .hover(move |s| {
                                                s.bg(tokens.danger.bg).text_color(tokens.danger.fg)
                                            })
                                            .tooltip(|window, cx| {
                                                Tooltip::new("删除文件").build(window, cx)
                                            })
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation()
                                            })
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.request_delete_workspace_path(
                                                    p_del.clone(),
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .child(Icon::new(LucideIcon::Trash).size(px(10.))),
                                    )
                                }),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.selected_tree_dir = p_click.parent().map(Path::to_path_buf);
                        this.selected_tree_target = Some((p_click.clone(), false));
                        this.open_file_from_tree(&p_click, readonly, window, cx);
                    }))
                    .context_menu(move |menu, window, cx| {
                        let mut menu = append_copy_path_submenu(
                            menu,
                            p_ctx.clone(),
                            false,
                            repo_root_ctx.clone(),
                            weak_file.clone(),
                            window,
                            cx,
                        );
                        menu = append_reveal_in_file_manager_item(
                            menu,
                            p_ctx.clone(),
                            false,
                            false,
                            weak_file.clone(),
                        );
                        if !readonly {
                            let p_r = p_ctx.clone();
                            let n_r = name_ren_ctx.clone();
                            let w_r = weak_file.clone();
                            menu = menu.separator().item(
                                PopupMenuItem::new("重命名")
                                    .icon(LucideIcon::Pencil)
                                    .on_click(move |_, window, cx| {
                                        if let Some(ent) = w_r.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.open_rename_modal(
                                                    RenameTarget::File {
                                                        path: p_r.clone(),
                                                        current_name: n_r.clone(),
                                                    },
                                                    window,
                                                    cx,
                                                );
                                            });
                                        }
                                    }),
                            );
                            if can_del_file {
                                let p_d = p_ctx.clone();
                                let w_d = weak_file.clone();
                                menu = menu.item(
                                    PopupMenuItem::new("删除文件")
                                        .icon(LucideIcon::Trash)
                                        .on_click(move |_, window, cx| {
                                            if let Some(ent) = w_d.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    this.request_delete_workspace_path(
                                                        p_d.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                });
                                            }
                                        }),
                                );
                            }
                        }
                        menu
                    }),
            );
        }
    }

    parent
}

fn max_consecutive_backticks(source: &str) -> usize {
    let mut max_run = 0;
    let mut cur_run = 0;
    for b in source.bytes() {
        if b == b'`' {
            cur_run += 1;
            if cur_run > max_run {
                max_run = cur_run;
            }
        } else {
            cur_run = 0;
        }
    }
    max_run
}

/// 共享富文本/文本工件预览容器（支持 Markdown + Frontmatter + Mermaid、HTML 及任意非 Markdown 代码/配置安全围栏预览）
pub(crate) fn render_rich_doc_preview(
    elem_id: SharedString,
    file_path: &Path,
    source: String,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> Div {
    let base_dir = file_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let img_base_dir = base_dir.clone();
    let link_base_dir = base_dir;
    let app_weak = cx.weak_entity();
    let ext = file_path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let tv = match ext.as_str() {
        "md" | "markdown" | "mdx" => {
            let host_id = elem_id.clone();
            TextView::markdown(elem_id, source)
                .plugin(FrontmatterPlugin)
                .plugin(crate::mermaid_plugin::MermaidPlugin::new_for_host(
                    theme.mode.is_dark(),
                    host_id,
                ))
        }
        "html" | "htm" => TextView::html(elem_id, source),
        _ => {
            let lang = match ext.as_str() {
                "sql" => "sql",
                "yaml" | "yml" => "yaml",
                "properties" => "properties",
                "json" => "json",
                "toml" => "toml",
                "xml" => "xml",
                "sh" => "bash",
                "rs" => "rust",
                "ts" | "tsx" => "typescript",
                "js" => "javascript",
                "java" => "java",
                _ => "text",
            };
            let fence = "`".repeat((max_consecutive_backticks(&source) + 1).max(3));
            let trailing_nl = if source.ends_with('\n') { "" } else { "\n" };
            let fenced = format!("{fence}{lang}\n{source}{trailing_nl}{fence}\n");
            TextView::markdown(elem_id, fenced)
        }
    }
    .style(TextViewStyle::default().table({
        let mut s = StyleRefinement::default();
        s.overflow.x = Some(Overflow::Scroll);
        s
    }))
    .scrollable(true)
    .selectable(true)
    .image_source(move |uri| {
        crate::state::resolve_markdown_image_source(uri.as_ref(), Some(&img_base_dir))
    })
    .on_link_click(move |url, _, window, cx| {
        let raw: &str = url.as_ref();
        if raw.starts_with("http://") || raw.starts_with("https://") || raw.starts_with("mailto:") {
            cx.open_url(raw);
            return;
        }
        let clean = raw.split('#').next().unwrap_or(raw);
        let (path_str, line_opt) = match clean.rsplit_once(':') {
            Some((p, n)) if !p.is_empty() && n.chars().all(|c| c.is_ascii_digit()) => {
                (p, n.parse::<u32>().ok())
            }
            _ => (clean, None),
        };
        let target = if let Some(rest) = path_str.strip_prefix("file://") {
            PathBuf::from(rest)
        } else {
            let p = Path::new(path_str);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                link_base_dir.join(p)
            }
        };
        if target.is_file()
            && let Some(ent) = app_weak.upgrade()
        {
            ent.update(cx, |app, cx| {
                app.open_terminal_file_link(target, line_opt, None, window, cx);
            });
        }
    })
    .w_full()
    .h_full();

    div()
        .size_full()
        .min_w(px(0.))
        .w_full()
        .overflow_hidden()
        .bg(theme.background)
        .px_5()
        .py_4()
        .child(tv)
}

fn render_doc_preview_pane(
    file_path: &Path,
    _kind: DocPreviewKind,
    source: String,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> Div {
    let elem_id = SharedString::from(format!("doc-preview-{}", file_path.display()));
    render_rich_doc_preview(elem_id, file_path, source, theme, cx)
}

/// 渲染代码视图顶部的已打开文件标签栏（支持多文件切换、重名路径消歧、修改圆点及快捷关闭）
fn render_open_files_bar(
    app: &ArbiterApp,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let mut name_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for tab in &app.open_files {
        let fname = tab
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("未命名")
            .to_string();
        *name_counts.entry(fname).or_insert(0) += 1;
    }

    let cur_editor_text = (app.current_file.is_some()
        && app.current_file_kind == OpenFileKind::Text)
        .then(|| app.code_editor.read(cx).value());

    let mut row = h_flex()
        .id("code-open-file-tabs")
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .overflow_x_scroll()
        .items_center()
        .px_1p5()
        .gap_1();

    for tab in &app.open_files {
        let active = app.current_file.as_ref() == Some(&tab.path);
        let fname = tab
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("未命名")
            .to_string();
        let (repo_name, rel_path) = app.workspace_relative_path(&tab.path);
        let label = if name_counts.get(&fname).copied().unwrap_or(0) > 1 {
            format!("{repo_name}/{fname}")
        } else {
            fname
        };
        let base_tip = if repo_name == "workspace" {
            tab.path.display().to_string()
        } else {
            format!("{repo_name}/{rel_path}")
        };
        let tip = if tab.kind == OpenFileKind::Text && tab.readonly {
            format!("{base_tip} [只读]")
        } else {
            base_tip
        };
        let is_dirty = if tab.kind != OpenFileKind::Text {
            false
        } else if active {
            !tab.readonly
                && cur_editor_text
                    .as_ref()
                    .is_some_and(|v| v.as_ref() != tab.disk_content.as_str())
        } else {
            tab.dirty
        };
        let icon = match tab.kind {
            OpenFileKind::Image { .. } => LucideIcon::Eye,
            OpenFileKind::Binary { .. } => LucideIcon::FileCode,
            OpenFileKind::Text => {
                if tab.readonly {
                    LucideIcon::Lock
                } else if doc_preview_kind(&tab.path).is_some() {
                    LucideIcon::Eye
                } else {
                    LucideIcon::FileCode
                }
            }
        };

        let p_click = tab.path.clone();
        let p_mid = tab.path.clone();
        let p_close = tab.path.clone();
        let p_ctx = tab.path.clone();
        let tab_id_key = tab.path.display().to_string();
        let open_files_len = app.open_files.len();
        let weak_tab = cx.weak_entity();

        let tokens = ui_tokens::UiTokens::from_theme(theme);
        let file_icon_col = if active {
            theme.primary
        } else {
            tokens.file_icon_color(&label)
        };
        row = row.child(
            h_flex()
                .id(SharedString::from(format!("code-file-tab-{tab_id_key}")))
                .relative()
                .overflow_hidden()
                .flex_shrink_0()
                .h(px(29.))
                .max_w(px(220.))
                .px_2p5()
                .gap_1p5()
                .items_center()
                .rounded_t(px(ui_tokens::RADIUS_MD))
                .cursor_pointer()
                .when(active, |el| {
                    el.bg(theme.background)
                        .border_t_1()
                        .border_l_1()
                        .border_r_1()
                        .border_color(theme.border)
                })
                .when(!active, |el| el.hover(|s| s.bg(tokens.row_hover)))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_open_tab(p_mid.clone(), window, cx);
                    }),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.selected_tree_target = Some((p_click.clone(), false));
                    this.activate_open_file_tab_without_focus(p_click.clone(), window, cx);
                }))
                .when(active, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(2.))
                            .bg(theme.primary),
                    )
                })
                .child(Icon::new(icon).size(px(12.)).text_color(file_icon_col))
                .when(is_dirty, |el| {
                    el.child(
                        div()
                            .w(px(6.))
                            .h(px(6.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(tokens.warning.fg),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_xs()
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if active {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        })
                        .truncate()
                        .child(label),
                )
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "code-file-tab-close-{tab_id_key}"
                        )))
                        .w(px(15.))
                        .h(px(15.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .text_color(theme.muted_foreground)
                        .hover(move |s| s.bg(tokens.danger.bg).text_color(tokens.danger.fg))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_open_tab(p_close.clone(), window, cx);
                        }))
                        .child(Icon::new(LucideIcon::X).size(px(11.))),
                )
                .context_menu(move |menu, window, cx| {
                    let p_c1 = p_ctx.clone();
                    let p_c2 = p_ctx.clone();
                    let w_c1 = weak_tab.clone();
                    let w_c2 = weak_tab.clone();
                    let w_c3 = weak_tab.clone();
                    let menu = append_copy_path_submenu(
                        menu,
                        p_ctx.clone(),
                        false,
                        None,
                        weak_tab.clone(),
                        window,
                        cx,
                    );
                    let menu = append_reveal_in_file_manager_item(
                        menu,
                        p_ctx.clone(),
                        false,
                        false,
                        weak_tab.clone(),
                    );
                    menu.separator()
                        .item(
                            PopupMenuItem::new("关闭标签")
                                .icon(LucideIcon::X)
                                .on_click(move |_, window, cx| {
                                    if let Some(ent) = w_c1.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.close_open_tab(p_c1.clone(), window, cx);
                                        });
                                    }
                                }),
                        )
                        .item(
                            PopupMenuItem::new("关闭其他标签")
                                .disabled(open_files_len <= 1)
                                .on_click(move |_, window, cx| {
                                    if let Some(ent) = w_c2.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.close_other_tabs(p_c2.clone(), window, cx);
                                        });
                                    }
                                }),
                        )
                        .item(PopupMenuItem::new("关闭全部标签").on_click(
                            move |_, window, cx| {
                                if let Some(ent) = w_c3.upgrade() {
                                    ent.update(cx, |this, cx| {
                                        this.close_all_file_tabs(window, cx);
                                    });
                                }
                            },
                        ))
                }),
        );
    }

    let mut bar = h_flex()
        .w_full()
        .h(px(ui_tokens::FILE_TABS_H))
        .flex_shrink_0()
        .overflow_hidden()
        .items_end()
        .bg(theme.sidebar)
        .border_b_1()
        .border_color(theme.border)
        .items_center()
        .child(row);

    if app.open_files.len() > 1 {
        let app_weak = cx.weak_entity();
        let cur_keep = app.current_file.clone();
        bar = bar.child(
            div().pr_1p5().flex_shrink_0().child(
                Button::new("code-file-tabs-more")
                    .ghost()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::Ellipsis)
                    .dropdown_menu(move |mut menu, _, _| {
                        if let Some(keep) = cur_keep.clone() {
                            let w_other = app_weak.clone();
                            menu = menu.item(PopupMenuItem::new("关闭其他标签").on_click(
                                move |_, window, cx| {
                                    if let Some(ent) = w_other.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.close_other_tabs(
                                                keep.clone(),
                                                window,
                                                cx,
                                            );
                                        });
                                    }
                                },
                            ));
                        }
                        let w_all = app_weak.clone();
                        menu.item(PopupMenuItem::new("关闭全部标签").on_click(
                            move |_, window, cx| {
                                if let Some(ent) = w_all.upgrade() {
                                    ent.update(cx, |this, cx| {
                                        this.close_all_file_tabs(window, cx);
                                    });
                                }
                            },
                        ))
                    }),
            ),
        );
    }

    bar.into_any_element()
}
