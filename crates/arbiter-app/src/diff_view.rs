use arbiter_git::DiffLineKind;
use arbiter_swarm::SwarmTaskStatus;
use arbiter_workspace::WorkspaceId;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::code_view::{
    append_copy_path_submenu, append_reveal_in_file_manager_item, render_review_target_picker,
};
use crate::modals::render_modern_checkbox;
use crate::state::{ArbiterApp, CommitAiInlineStatus, CommitAiSurface, InlineReviewDraft};
use crate::ui_tokens;

/// 单仓更多操作下拉菜单按钮
fn build_repo_menu_button(
    id_prefix: &str,
    rname: String,
    rpath: std::path::PathBuf,
    _base_hint: String,
    app_weak: WeakEntity<ArbiterApp>,
) -> impl IntoElement {
    Button::new(SharedString::from(format!("{id_prefix}-{rname}")))
        .ghost()
        .with_size(Size::XSmall)
        .icon(LucideIcon::Ellipsis)
        .dropdown_menu(move |menu, _, _| {
            let w1 = app_weak.clone();
            let rn1 = rname.clone();
            let w2 = app_weak.clone();
            let rn2 = rname.clone();
            let w3 = app_weak.clone();
            let rn3 = rname.clone();
            let w4 = app_weak.clone();
            let rn4 = rname.clone();
            let w5 = app_weak.clone();
            let rn5 = rname.clone();
            let w6 = app_weak.clone();
            let rn6 = rname.clone();
            let w7 = app_weak.clone();
            let rn7 = rname.clone();
            let rp7 = rpath.clone();

            menu.item(PopupMenuItem::new("拉取此仓").on_click(move |_, _, cx| {
                if let Some(ent) = w1.upgrade() {
                    ent.update(cx, |this, cx| {
                        this.pull_workspace_repos(Some(rn1.clone()), cx);
                    });
                }
            }))
            .item(PopupMenuItem::new("推送此仓").on_click(move |_, _, cx| {
                if let Some(ent) = w2.upgrade() {
                    ent.update(cx, |this, cx| {
                        this.push_workspace_repos(Some(rn2.clone()), cx);
                    });
                }
            }))
            .item(PopupMenuItem::new("合并分支...").on_click(move |_, _, cx| {
                if let Some(ent) = w3.upgrade() {
                    ent.update(cx, |this, cx| {
                        this.open_git_ops_modal(Some(rn3.clone()), cx);
                    });
                }
            }))
            .item(
                PopupMenuItem::new("暂存此仓 (Stash)").on_click(move |_, window, cx| {
                    if let Some(ent) = w5.upgrade() {
                        ent.update(cx, |this, cx| {
                            this.stash_workspace_or_repo(Some(rn5.clone()), false, window, cx);
                        });
                    }
                }),
            )
            .item(
                PopupMenuItem::new("弹出暂存 (Stash Pop)").on_click(move |_, window, cx| {
                    if let Some(ent) = w6.upgrade() {
                        ent.update(cx, |this, cx| {
                            this.stash_workspace_or_repo(Some(rn6.clone()), true, window, cx);
                        });
                    }
                }),
            )
            .item(PopupMenuItem::new("分支管理...").on_click(move |_, _, cx| {
                if let Some(ent) = w4.upgrade() {
                    ent.update(cx, |this, cx| {
                        this.open_git_ops_modal(Some(rn4.clone()), cx);
                    });
                }
            }))
            .separator()
            .item(
                PopupMenuItem::new("撤销上次提交").on_click(move |_, _, cx| {
                    if let Some(ent) = w7.upgrade() {
                        ent.update(cx, |this, cx| {
                            this.undo_last_commit_action(rn7.clone(), rp7.clone(), cx);
                        });
                    }
                }),
            )
        })
}

/// 渲染工作区未提交变更子视图
pub fn render_changes_subview(
    app: &mut ArbiterApp,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let Some(ws) = app.active_workspace() else {
        return div().size_full().into_any_element();
    };
    let ws_id = ws.id;
    if app.pending_clear_diff_clean_search {
        app.pending_clear_diff_clean_search = false;
        app.diff_clean_repo_search_input
            .update(cx, |input, cx| input.set_value("", window, cx));
    }
    let clean_search = app
        .diff_clean_repo_search_input
        .read(cx)
        .value()
        .trim()
        .to_lowercase();
    let active_proj = app.active_project();
    let app_weak_top = cx.weak_entity();

    let statuses = app.repo_git_statuses.clone();
    let diff_groups = app.diff_groups.clone();
    let selected_diff = app.selected_diff_file.clone();

    let repo_cards: Vec<(
        String,
        std::path::PathBuf,
        String,
        usize,
        usize,
        bool,
        Vec<arbiter_git::ChangedFile>,
        Vec<arbiter_git::ChangedFile>,
    )> = if !statuses.is_empty() {
        statuses
            .iter()
            .map(|st| {
                let files = diff_groups
                    .iter()
                    .find(|g| g.repo_name == st.repo_name)
                    .map(|g| g.files.clone())
                    .unwrap_or_default();
                let has_conflict = st.merging
                    || files
                        .iter()
                        .any(|f| f.kind == arbiter_git::FileChangeKind::Conflicted);
                (
                    st.repo_name.clone(),
                    st.repo_path.clone(),
                    st.branch.clone(),
                    st.ahead,
                    st.behind,
                    has_conflict,
                    files,
                    st.unpushed_files.clone(),
                )
            })
            .collect()
    } else {
        diff_groups
            .iter()
            .map(|g| {
                (
                    g.repo_name.clone(),
                    g.repo_path.clone(),
                    g.branch.clone(),
                    0,
                    0,
                    false,
                    g.files.clone(),
                    Vec::new(),
                )
            })
            .collect()
    };

    let total_changed: usize = repo_cards.iter().map(|c| c.6.len()).sum();
    let total_unpushed: usize = repo_cards.iter().map(|c| c.7.len()).sum();
    let mut active_repos = Vec::new();
    let mut clean_repos = Vec::new();
    for card in repo_cards {
        if !card.6.is_empty() || !card.7.is_empty() || card.5 || card.3 > 0 || card.4 > 0 {
            active_repos.push(card);
        } else {
            clean_repos.push(card);
        }
    }

    let mut left = v_flex()
        .size_full()
        .overflow_hidden()
        .bg(theme.sidebar)
        .p_2()
        .gap_1p5()
        .child(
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
                        .child(if total_changed > 0 {
                            format!("变更文件 ({total_changed})")
                        } else if total_unpushed > 0 {
                            format!("待推送文件 ({total_unpushed})")
                        } else {
                            "仓库状态".to_string()
                        }),
                )
                .child(
                    Button::new("diff-sidebar-refresh")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::RefreshCw)
                        .tooltip("刷新变更")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.force_refresh_diffs_with_repo_rescan(cx);
                        })),
                )
                .child(
                    Button::new("diff-collapse-list")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::PanelLeftClose)
                        .tooltip("折叠列表")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.diff_list_collapsed = true;
                            cx.notify();
                        })),
                ),
        );

    let mut file_list = v_flex()
        .id("diff-repo-list-scroll")
        .flex_1()
        .overflow_y_scroll()
        .gap_2();

    for (rname, rpath, rbranch, ahead, behind, has_conflicts, files, unpushed_files) in active_repos
    {
        let fold_key = format!("diff-repo:{ws_id}:{rname}");
        let collapsed = app.is_group_collapsed(&fold_key);
        let fold_key_click = fold_key.clone();

        let commit_input = app.ensure_diff_commit_input(&rname, window, cx);
        let repo_tip = format!("{rname} [{rbranch}]");
        let rname_abort = rname.clone();
        let rpath_abort = rpath.clone();

        let base_hint = active_proj
            .as_ref()
            .and_then(|p| p.find_repo(&rname).map(|m| p.resolve_base_branch(m)))
            .unwrap_or_else(|| "master".to_string());

        let mut g_box = v_flex()
            .flex_shrink_0()
            .rounded(px(ui_tokens::RADIUS_LG))
            .border_1()
            .border_color(if has_conflicts {
                tokens.danger.fg
            } else {
                tokens.border_subtle
            })
            .bg(theme.background)
            .p_2()
            .gap_1();

        let hdr_toggle = h_flex()
            .id(SharedString::from(format!("diff-hdr-{rname}")))
            .flex_1()
            .min_w(px(0.))
            .items_center()
            .justify_between()
            .gap_1()
            .cursor_pointer()
            .rounded_sm()
            .px_1()
            .py_0p5()
            .hover(|s| s.bg(theme.accent.opacity(0.35)))
            .tooltip(move |window, cx| Tooltip::new(repo_tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_group_collapsed(fold_key_click.clone(), cx);
            }))
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .items_center()
                    .gap_1()
                    .child(
                        Icon::new(if collapsed {
                            LucideIcon::ChevronRight
                        } else {
                            LucideIcon::ChevronDown
                        })
                        .size(px(12.))
                        .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.primary)
                            .truncate()
                            .child(rname.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(rbranch.clone()),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .when(has_conflicts, |el| {
                        let danger = ui_tokens::semantic_danger(&theme);
                        el.child(
                            div()
                                .px_1()
                                .rounded_sm()
                                .bg(danger.opacity(0.14))
                                .text_xs()
                                .text_color(danger)
                                .child("冲突"),
                        )
                    })
                    .when(ahead > 0, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(ui_tokens::semantic_success(&theme))
                                .child(format!("↑{ahead}")),
                        )
                    })
                    .when(behind > 0, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(ui_tokens::semantic_warning(&theme))
                                .child(format!("↓{behind}")),
                        )
                    })
                    .when(!files.is_empty(), |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("{}", files.len())),
                        )
                    }),
            );

        let hdr_row = h_flex()
            .w_full()
            .items_center()
            .gap_0p5()
            .child(hdr_toggle)
            .child(build_repo_menu_button(
                "repo-menu",
                rname.clone(),
                rpath.clone(),
                base_hint,
                app_weak_top.clone(),
            ));

        g_box = g_box.child(hdr_row);

        if !collapsed {
            if has_conflicts {
                g_box = g_box.child(
                    h_flex()
                        .px_1p5()
                        .py_1()
                        .items_center()
                        .justify_between()
                        .rounded_sm()
                        .bg(ui_tokens::banner_danger_bg(&theme))
                        .border_1()
                        .border_color(ui_tokens::semantic_danger(&theme).opacity(0.28))
                        .child(
                            div()
                                .text_xs()
                                .text_color(ui_tokens::semantic_danger(&theme))
                                .child("存在合并冲突"),
                        )
                        .child(
                            Button::new(SharedString::from(format!("repo-abort-merge-{rname}")))
                                .secondary()
                                .with_size(Size::XSmall)
                                .label("中止合并")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.abort_repo_merge(
                                        rname_abort.clone(),
                                        rpath_abort.clone(),
                                        cx,
                                    );
                                })),
                        ),
                );
            }

            if !files.is_empty() {
                if files.len() > 1 {
                    let checked_cnt = files
                        .iter()
                        .filter(|f| {
                            !app.diff_unchecked_files
                                .contains(&(rname.clone(), f.rel_path.clone()))
                        })
                        .count();
                    let all_checked = checked_cnt == files.len();
                    let rname_all = rname.clone();
                    g_box = g_box.child(
                        h_flex().px_1().items_center().justify_between().child(
                            h_flex()
                                .id(SharedString::from(format!("repo-check-all-{rname}")))
                                .gap_1p5()
                                .items_center()
                                .px_1()
                                .py_0p5()
                                .rounded_sm()
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.accent.opacity(0.6)))
                                .child(render_modern_checkbox(all_checked, &theme))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(format!("全选 ({checked_cnt}/{})", files.len())),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_all_repo_files_checked(
                                        rname_all.clone(),
                                        !all_checked,
                                        cx,
                                    );
                                })),
                        ),
                    );
                }

                let weak_diff_files = cx.weak_entity();
                for f in &files {
                    let is_active = selected_diff
                        .as_ref()
                        .is_some_and(|(rn, _, rp)| rn == &rname && rp == &f.rel_path);
                    let is_checked = !app
                        .diff_unchecked_files
                        .contains(&(rname.clone(), f.rel_path.clone()));
                    let rname_chk = rname.clone();
                    let rel_chk = f.rel_path.clone();

                    let rn_open = rname.clone();
                    let rp_open = rpath.clone();
                    let rel_open = f.rel_path.clone();

                    let rn_disc = rname.clone();
                    let rp_disc = rpath.clone();
                    let rel_disc = f.rel_path.clone();
                    let kind_disc = f.kind;
                    let file_tip = f.rel_path.clone();
                    let ctx_target_path = rpath.join(&f.rel_path);
                    let ctx_repo_root = rpath.clone();
                    let ctx_is_deleted = f.kind == arbiter_git::FileChangeKind::Deleted;
                    let weak_f = weak_diff_files.clone();

                    let badge_color: Hsla = match f.kind {
                        arbiter_git::FileChangeKind::Untracked => theme.muted_foreground,
                        _ => tokens.git_status_tone(f.kind.badge()).fg,
                    };
                    let diff_file_group = SharedString::from(format!(
                        "diff-f-group-{}-{}",
                        rname, f.rel_path
                    ));

                    g_box = g_box.child(
                        h_flex()
                            .id(SharedString::from(format!(
                                "diff-f-{}-{}",
                                rname, f.rel_path
                            )))
                            .group(diff_file_group.clone())
                            .w_full()
                            .h(px(ui_tokens::TREE_ROW_H))
                            .flex_shrink_0()
                            .px_1p5()
                            .gap_1()
                            .items_center()
                            .rounded(px(ui_tokens::RADIUS_SM))
                            .cursor_pointer()
                            .bg(if is_active {
                                tokens.row_active
                            } else {
                                theme.transparent
                            })
                            .hover(|s| {
                                if is_active {
                                    s.bg(tokens.row_active)
                                } else {
                                    s.bg(tokens.row_hover)
                                }
                            })
                            .tooltip(move |window, cx| {
                                Tooltip::new(file_tip.clone()).build(window, cx)
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.global_canvas_focus.focus(window, cx);
                                this.open_diff_file(
                                    rn_open.clone(),
                                    rp_open.clone(),
                                    rel_open.clone(),
                                    cx,
                                );
                            }))
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "diff-chk-{}-{}",
                                        rname, f.rel_path
                                    )))
                                    .flex_shrink_0()
                                    .child(render_modern_checkbox(is_checked, &theme))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_diff_file_checked(
                                            rname_chk.clone(),
                                            rel_chk.clone(),
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                div()
                                    .w(px(14.))
                                    .flex_shrink_0()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(badge_color)
                                    .child(f.kind.badge()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(f.rel_path.clone()),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "diff-disc-{}-{}",
                                        rname, f.rel_path
                                    )))
                                    .opacity(0.0)
                                    .group_hover(diff_file_group, |s| s.opacity(1.0))
                                    .w(px(18.))
                                    .h(px(18.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(ui_tokens::RADIUS_SM))
                                    .text_color(theme.muted_foreground)
                                    .hover(move |s| {
                                        s.bg(tokens.danger.bg).text_color(tokens.danger.fg)
                                    })
                                    .tooltip(|window, cx| {
                                        Tooltip::new("还原此文件修改").build(window, cx)
                                    })
                                    .child(Icon::new(LucideIcon::Undo2).size(px(12.)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.discard_diff_file_action(
                                            rn_disc.clone(),
                                            rp_disc.clone(),
                                            rel_disc.clone(),
                                            kind_disc,
                                            cx,
                                        );
                                    })),
                            )
                            .context_menu(move |menu, window, cx| {
                                let menu = append_copy_path_submenu(
                                    menu,
                                    ctx_target_path.clone(),
                                    false,
                                    Some(ctx_repo_root.clone()),
                                    weak_f.clone(),
                                    window,
                                    cx,
                                );
                                append_reveal_in_file_manager_item(
                                    menu,
                                    ctx_target_path.clone(),
                                    false,
                                    ctx_is_deleted,
                                    weak_f.clone(),
                                )
                            }),
                    );
                }

                let rname_c1 = rname.clone();
                let rpath_c1 = rpath.clone();
                let rname_c2 = rname.clone();
                let rpath_c2 = rpath.clone();
                let rname_ai = rname.clone();
                let rpath_ai = rpath.clone();
                let ai_generating =
                    app.is_ai_commit_generating(ws_id, CommitAiSurface::Diff, &rname);
                let ai_selected_files: Vec<String> = files
                    .iter()
                    .filter(|f| {
                        !app.diff_unchecked_files
                            .contains(&(rname.clone(), f.rel_path.clone()))
                    })
                    .map(|f| f.rel_path.clone())
                    .collect();
                let ai_tooltip = if ai_generating {
                    "正在生成提交说明（手改输入将自动保留）"
                } else {
                    "基于选中文件生成提交说明（手改输入不覆盖）"
                };
                let ai_inline_status = app
                    .commit_ai_inline_status(ws_id, CommitAiSurface::Diff, &rname)
                    .or_else(|| {
                        ai_generating.then_some(CommitAiInlineStatus::Generating)
                    });
                g_box = g_box.child(
                    v_flex()
                        .pt_1()
                        .gap_1()
                        .child(
                            Input::new(&commit_input).small().suffix(
                                Button::new(SharedString::from(format!("diff-gen-msg-{rname}")))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .compact()
                                    .loading(ai_generating)
                                    .disabled(ai_generating)
                                    .when(!ai_generating, |b| b.label("✨"))
                                    .tooltip(ai_tooltip)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if this.is_ai_commit_generating(
                                            ws_id,
                                            CommitAiSurface::Diff,
                                            &rname_ai,
                                        ) {
                                            return;
                                        }
                                        this.trigger_ai_commit_message(
                                            ws_id,
                                            CommitAiSurface::Diff,
                                            rname_ai.clone(),
                                            rpath_ai.clone(),
                                            ai_selected_files.clone(),
                                            None,
                                            true,
                                            Some(window.window_handle()),
                                            cx,
                                        );
                                    })),
                            ),
                        )
                        .when_some(
                            crate::board::deliver_drawer::render_commit_ai_inline_status(
                                ai_inline_status,
                                &theme,
                            ),
                            |el, status| el.child(status),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .truncate(),
                                )
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .gap_1()
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "diff-commit-{rname}"
                                            )))
                                            .secondary()
                                            .with_size(Size::XSmall)
                                            .label("提交")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.commit_repo_from_diff(
                                                    rname_c1.clone(),
                                                    rpath_c1.clone(),
                                                    false,
                                                    window,
                                                    cx,
                                                );
                                            })),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "diff-commit-push-{rname}"
                                            )))
                                            .primary()
                                            .with_size(Size::XSmall)
                                            .label("提交并推送")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.commit_repo_from_diff(
                                                    rname_c2.clone(),
                                                    rpath_c2.clone(),
                                                    true,
                                                    window,
                                                    cx,
                                                );
                                            })),
                                        ),
                                ),
                        ),
                );
            }
            if ahead > 0 && !unpushed_files.is_empty() {
                let rname_push = rname.clone();
                g_box = g_box.child(
                    h_flex()
                        .mt_1()
                        .px_1()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(tokens.success.fg)
                                .child(format!(
                                    "待推送提交变更 (↑{ahead} · {})",
                                    unpushed_files.len()
                                )),
                        )
                        .child(
                            Button::new(SharedString::from(format!("diff-quick-push-{rname}")))
                                .secondary()
                                .with_size(Size::XSmall)
                                .label("推送")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.push_workspace_repos(Some(rname_push.clone()), cx);
                                })),
                        ),
                );
                let weak_unpushed = cx.weak_entity();
                for uf in &unpushed_files {
                    let u_rel = uf.rel_path.clone();
                    let u_kind = uf.kind;
                    let badge = u_kind.badge();
                    let badge_color = match u_kind {
                        arbiter_git::FileChangeKind::Untracked => theme.muted_foreground,
                        _ => tokens.git_status_tone(badge).fg,
                    };
                    let is_sel = selected_diff
                        .as_ref()
                        .is_some_and(|(sr, sp, sf)| sr == &rname && sp == &rpath && sf == &u_rel);
                    let rn_click = rname.clone();
                    let rp_click = rpath.clone();
                    let rf_click = u_rel.clone();
                    let u_tip = u_rel.clone();
                    let u_ctx_path = rpath.join(&u_rel);
                    let u_ctx_repo = rpath.clone();
                    let u_ctx_deleted = u_kind == arbiter_git::FileChangeKind::Deleted;
                    let weak_u = weak_unpushed.clone();
                    g_box = g_box.child(
                        h_flex()
                            .id(SharedString::from(format!("diff-unpushed-{rname}-{u_rel}")))
                            .w_full()
                            .px_1p5()
                            .py_0p5()
                            .gap_1p5()
                            .items_center()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(if is_sel {
                                theme.primary.opacity(0.14)
                            } else {
                                theme.transparent
                            })
                            .hover(|s| s.bg(theme.accent.opacity(0.55)))
                            .tooltip(move |window, cx| Tooltip::new(u_tip.clone()).build(window, cx))
                            .child(
                                div()
                                    .w(px(12.))
                                    .flex_shrink_0()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(badge_color)
                                    .child(badge),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(u_rel),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.global_canvas_focus.focus(window, cx);
                                this.open_unpushed_file_diff(
                                    rn_click.clone(),
                                    rp_click.clone(),
                                    rf_click.clone(),
                                    cx,
                                );
                            }))
                            .context_menu(move |menu, window, cx| {
                                let menu = append_copy_path_submenu(
                                    menu,
                                    u_ctx_path.clone(),
                                    false,
                                    Some(u_ctx_repo.clone()),
                                    weak_u.clone(),
                                    window,
                                    cx,
                                );
                                append_reveal_in_file_manager_item(
                                    menu,
                                    u_ctx_path.clone(),
                                    false,
                                    u_ctx_deleted,
                                    weak_u.clone(),
                                )
                            }),
                    );
                }
            }
        }
        file_list = file_list.child(g_box);
    }

    if total_changed == 0 && total_unpushed == 0 && !clean_repos.is_empty() {
        file_list = file_list.child(
            div()
                .px_1()
                .py_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("工作区干净（无未提交或待推送变更）"),
        );
    }

    if !clean_repos.is_empty() {
        let clean_open_key = format!("diff-clean-open:{ws_id}");
        let clean_expanded = app.is_group_collapsed(&clean_open_key);
        let clean_open_click = clean_open_key.clone();
        let clean_total = clean_repos.len();
        let clean_repos: Vec<_> = clean_repos
            .into_iter()
            .filter(|(name, _, branch, ..)| {
                clean_search.is_empty()
                    || name.to_lowercase().contains(&clean_search)
                    || branch.to_lowercase().contains(&clean_search)
            })
            .collect();
        let clean_cnt = clean_repos.len();

        let mut clean_box = v_flex()
            .flex_shrink_0()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .p_1p5()
            .gap_1()
            .child(
                h_flex()
                    .id("diff-clean-repos-hdr")
                    .w_full()
                    .px_1()
                    .py_0p5()
                    .gap_1()
                    .items_center()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.accent.opacity(0.35)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_group_collapsed(clean_open_click.clone(), cx);
                    }))
                    .child(
                        Icon::new(if clean_expanded {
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
                            .text_color(theme.muted_foreground)
                            .child(format!("无变更仓库 ({clean_cnt}/{clean_total})")),
                    ),
            );

        if clean_expanded {
            let clean_search_input = app.diff_clean_repo_search_input.clone();
            clean_box = clean_box.child(
                h_flex()
                    .gap_1()
                    .child(
                        Input::new(&app.diff_clean_repo_search_input)
                            .small()
                            .w_full(),
                    )
                    .child(
                        Button::new("diff-clean-repo-search-clear")
                            .secondary()
                            .with_size(Size::XSmall)
                            .label("清空")
                            .on_click(cx.listener(move |_, _, window, cx| {
                                clean_search_input.update(cx, |input, cx| {
                                    input.set_value("", window, cx);
                                });
                            })),
                    ),
            );
            if clean_repos.is_empty() {
                clean_box = clean_box.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("没有匹配的仓库"),
                );
            }
            for (rname, rpath, rbranch, _, _, _, _, _) in clean_repos {
                let base_hint = active_proj
                    .as_ref()
                    .and_then(|p| p.find_repo(&rname).map(|m| p.resolve_base_branch(m)))
                    .unwrap_or_else(|| "master".to_string());
                clean_box = clean_box.child(
                    h_flex()
                        .w_full()
                        .px_1p5()
                        .py_0p5()
                        .items_center()
                        .justify_between()
                        .gap_1()
                        .rounded_sm()
                        .hover(|s| s.bg(theme.accent.opacity(0.25)))
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w(px(0.))
                                .gap_1()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.foreground)
                                        .truncate()
                                        .child(rname.clone()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .truncate()
                                        .child(rbranch),
                                ),
                        )
                        .child(build_repo_menu_button(
                            "clean-repo-menu",
                            rname,
                            rpath,
                            base_hint,
                            app_weak_top.clone(),
                        )),
                );
            }
        }
        file_list = file_list.child(clean_box);
    }

    if statuses.is_empty() && diff_groups.is_empty() {
        file_list = file_list.child(
            div()
                .p_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("暂无仓库"),
        );
    }
    left = left.child(file_list);

    let diff_pane = render_diff_reader_pane(
        app,
        ws_id,
        "diff-target-picker",
        "选择左侧文件查看差异",
        &theme,
        cx,
    );

    h_resizable("diff-list-content-split")
        .child(
            resizable_panel()
                .size(px(330.))
                .size_range(px(200.)..px(640.))
                .fixed()
                .visible(!app.diff_list_collapsed)
                .child(left),
        )
        .child(resizable_panel().child(div().size_full().overflow_hidden().child(diff_pane)))
        .into_any_element()
}

/// 渲染 Git 提交历史子视图（左侧提交 + 变更文件，右侧全高 Diff 阅读器）
pub fn render_history_subview(
    app: &mut ArbiterApp,
    _window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let Some(ws) = app.active_workspace() else {
        return div().size_full().into_any_element();
    };
    let ws_id = ws.id;

    let mut commit_list = v_flex()
        .id("diff-git-log-commits")
        .size_full()
        .overflow_y_scroll()
        .p_2()
        .gap_1()
        .bg(theme.sidebar);

    if app.git_commits.is_empty() {
        commit_list = commit_list.child(ui_tokens::empty_state_view(
            LucideIcon::GitCommitHorizontal,
            "暂无提交记录",
            "关联仓库尚无历史提交",
            &theme,
        ));
    } else {
        for (ci, c) in app.git_commits.iter().enumerate() {
            let is_sel = app
                .selected_git_commit
                .as_ref()
                .is_some_and(|sc| sc.hash == c.hash && sc.repo_name == c.repo_name);
            let c_click = c.clone();
            let c_tip = format!(
                "[{}] {} ({} · {})\n{}",
                c.repo_name, c.short_hash, c.author, c.rel_time, c.subject
            );

            commit_list = commit_list.child(
                v_flex()
                    .id(SharedString::from(format!("git-log-row-{ci}")))
                    .w_full()
                    .flex_shrink_0()
                    .px_2p5()
                    .py_1p5()
                    .gap_1()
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
                    .tooltip(move |window, cx| Tooltip::new(c_tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_git_commit(c_click.clone(), cx);
                    }))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded(px(ui_tokens::RADIUS_SM))
                                    .bg(tokens.accent_soft)
                                    .font_family("Menlo")
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.primary)
                                    .child(c.short_hash.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_xs()
                                    .font_weight(if is_sel {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(c.subject.clone()),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_1p5()
                            .child(
                                div()
                                    .px_1()
                                    .rounded(px(ui_tokens::RADIUS_SM))
                                    .bg(theme.muted)
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(c.repo_name.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(tokens.text_muted)
                                    .child(format!("{} · {}", c.author, c.rel_time)),
                            ),
                    ),
            );
        }
    }

    let mut commit_files_col = v_flex()
        .id("diff-git-log-files")
        .size_full()
        .overflow_y_scroll()
        .p_2()
        .gap_1()
        .border_t_1()
        .border_color(theme.border)
        .bg(theme.sidebar);

    if let Some(sel_commit) = &app.selected_git_commit {
        let rn_cp = sel_commit.repo_name.clone();
        let rp_cp = sel_commit.repo_path.clone();
        let hash_cp = sel_commit.hash.clone();
        let rn_rv = sel_commit.repo_name.clone();
        let rp_rv = sel_commit.repo_path.clone();
        let hash_rv = sel_commit.hash.clone();

        commit_files_col = commit_files_col.child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .justify_between()
                .gap_1()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .truncate()
                        .child(format!(
                            "{} · {} ({})",
                            sel_commit.repo_name,
                            sel_commit.short_hash,
                            app.selected_commit_files.len()
                        )),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1()
                        .child(
                            Button::new("log-sel-cherry-pick")
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("Cherry-Pick")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.cherry_pick_action(
                                        rn_cp.clone(),
                                        rp_cp.clone(),
                                        hash_cp.clone(),
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new("log-sel-revert")
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("Revert")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.revert_commit_action(
                                        rn_rv.clone(),
                                        rp_rv.clone(),
                                        hash_rv.clone(),
                                        cx,
                                    );
                                })),
                        ),
                ),
        );

        let selected_diff = app.selected_diff_file.clone();
        let weak_log_files = cx.weak_entity();
        for f in &app.selected_commit_files {
            let rn = sel_commit.repo_name.clone();
            let rp = sel_commit.repo_path.clone();
            let hash = sel_commit.hash.clone();
            let rel = f.rel_path.clone();
            let is_sel = selected_diff
                .as_ref()
                .is_some_and(|(srn, _, srel)| srn == &rn && srel == &rel);
            let tip = f.rel_path.clone();
            let log_ctx_path = sel_commit.repo_path.join(&f.rel_path);
            let log_ctx_repo = sel_commit.repo_path.clone();
            let weak_log = weak_log_files.clone();
            commit_files_col = commit_files_col.child(
                h_flex()
                    .id(SharedString::from(format!(
                        "log-file-{}-{}",
                        sel_commit.hash, f.rel_path
                    )))
                    .w_full()
                    .h(px(24.))
                    .flex_shrink_0()
                    .px_1p5()
                    .gap_1()
                    .items_center()
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(if is_sel {
                        theme.primary.opacity(0.14)
                    } else {
                        theme.transparent
                    })
                    .hover(|s| s.bg(theme.accent.opacity(0.45)))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.global_canvas_focus.focus(window, cx);
                        this.open_commit_file_diff(
                            rn.clone(),
                            rp.clone(),
                            hash.clone(),
                            rel.clone(),
                            cx,
                        );
                    }))
                    .child(
                        div()
                            .w(px(14.))
                            .flex_shrink_0()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.primary)
                            .child(f.kind.badge()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(theme.foreground)
                            .truncate()
                            .child(f.rel_path.clone()),
                    )
                    .context_menu(move |menu, window, cx| {
                        append_copy_path_submenu(
                            menu,
                            log_ctx_path.clone(),
                            false,
                            Some(log_ctx_repo.clone()),
                            weak_log.clone(),
                            window,
                            cx,
                        )
                    }),
            );
        }
    } else {
        commit_files_col = commit_files_col.child(
            div()
                .p_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("选择提交查看文件"),
        );
    }

    let left_split = v_resizable("history-left-split")
        .child(
            resizable_panel()
                .size_range(px(160.)..Pixels::MAX)
                .child(commit_list),
        )
        .child(
            resizable_panel()
                .size(px(220.))
                .size_range(px(120.)..px(480.))
                .child(commit_files_col),
        );

    let diff_pane = render_diff_reader_pane(
        app,
        ws_id,
        "history-target-picker",
        "选择左侧提交查看差异",
        &theme,
        cx,
    );

    h_resizable("history-main-split")
        .child(
            resizable_panel()
                .size(px(420.))
                .size_range(px(260.)..px(720.))
                .fixed()
                .child(left_split),
        )
        .child(resizable_panel().child(div().size_full().overflow_hidden().child(diff_pane)))
        .into_any_element()
}

fn render_diff_reader_pane(
    app: &ArbiterApp,
    ws_id: WorkspaceId,
    picker_id: &'static str,
    empty_hint: &'static str,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = ui_tokens::UiTokens::from_theme(theme);
    let mut diff_pane = v_flex().size_full().overflow_hidden();

    let selected_meta = app.selected_diff_file.as_ref().map(|(rn, rp, rel)| {
        let kind = app
            .diff_groups
            .iter()
            .find(|g| &g.repo_name == rn)
            .and_then(|g| g.files.iter().find(|f| &f.rel_path == rel))
            .map(|f| f.kind)
            .unwrap_or(arbiter_git::FileChangeKind::Modified);
        (rn.clone(), rp.clone(), rel.clone(), kind)
    });
    let jump_line = app.diff_sel_start.unwrap_or(1).saturating_sub(1) as u32;
    let is_commit_view = app.viewing_commit_diff.is_some();
    let sel_badge = match (app.diff_sel_start, app.diff_sel_end) {
        (Some(s), Some(e)) => Some(format!("L{}-L{}", s.min(e), s.max(e))),
        (Some(s), None) => Some(format!("L{s}")),
        _ => None,
    };

    if app.current_diff.is_some() {
        diff_pane = diff_pane.child(
            h_flex()
                .px_3()
                .py_1p5()
                .gap_2()
                .items_center()
                .border_b_1()
                .border_color(theme.border)
                .bg(theme.sidebar)
                .when_some(app.viewing_commit_diff.as_ref(), |el, short_hash| {
                    el.child(ui_tokens::status_pill(short_hash.clone(), &tokens.purple))
                })
                .when_some(selected_meta, |el, (rn, rp, rel, kind)| {
                    let open_path = rp.join(&rel);
                    let display_path = format!("{rn}/{rel}");
                    el.child(
                        div()
                            .max_w(px(260.))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .truncate()
                            .child(display_path),
                    )
                    .child(
                        Button::new("diff-open-source")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Pencil)
                            .label("编辑文件")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_file_for_editing(&open_path, jump_line, 0, window, cx);
                            })),
                    )
                    .when(!is_commit_view, |el2| {
                        el2.child(
                            Button::new("diff-discard-file")
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("还原")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.discard_diff_file_action(
                                        rn.clone(),
                                        rp.clone(),
                                        rel.clone(),
                                        kind,
                                        cx,
                                    );
                                })),
                        )
                    })
                })
                .when_some(sel_badge, |el, badge| {
                    el.child(
                        Button::new("diff-clear-sel")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::X)
                            .label(badge)
                            .tooltip("清除选区")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.diff_sel_start = None;
                                this.diff_sel_end = None;
                                cx.notify();
                            })),
                    )
                })
                .child(render_review_target_picker(picker_id, ws_id, app, cx))
                .child(Button::new("diff-review-drafts").secondary().with_size(Size::XSmall)
                    .label("评审草稿")
                    .on_click(cx.listener(|app, _, window, cx| { app.open_inline_reviews(window, cx); })))
                .children(app.diff_sel_start.is_some().then(|| Button::new("diff-side-chat")
                    .secondary().with_size(Size::XSmall).label("选区旁聊")
                    .on_click(cx.listener(|app, _, window, cx| {
                        if let Some((selected, context)) = diff_side_chat_text(app) {
                            app.open_side_chat(app.active_side_chat_target(), selected, context, window, cx);
                        }
                    }))))
                .child({
                    let review_tasks: Vec<_> = app
                        .active_flow_tasks(ws_id)
                        .into_iter()
                        .filter(|t| t.status == SwarmTaskStatus::Review)
                        .collect();
                    let cur_key = app.inline_review_task(ws_id).map(str::to_owned);
                    let weak_diff = cx.weak_entity();
                    if review_tasks.is_empty() && cur_key.is_none() {
                        div().into_any_element()
                    } else {
                        let lbl = cur_key
                            .as_deref()
                            .map(|k| format!("打回 #{k} ▾"))
                            .unwrap_or_else(|| "仅发批注 ▾".to_string());
                        Button::new("diff-reject-task-picker")
                            .secondary()
                            .with_size(Size::XSmall)
                            .label(lbl)
                            .dropdown_menu(move |mut menu, _, _| {
                                let w0 = weak_diff.clone();
                                menu = menu.item(
                                    PopupMenuItem::new("仅发批注（不改看板）")
                                        .checked(cur_key.is_none())
                                        .on_click(move |_, _, cx| {
                                            if let Some(ent) = w0.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    this.set_inline_review_task(ws_id, None, cx);
                                                });
                                            }
                                        }),
                                );
                                for t in &review_tasks {
                                    let tk = t.key.clone();
                                    let w = weak_diff.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(format!("打回 #{}: {}", t.key, t.title))
                                            .checked(cur_key.as_deref() == Some(t.key.as_str()))
                                            .on_click(move |_, _, cx| {
                                                if let Some(ent) = w.upgrade() {
                                                    ent.update(cx, |this, cx| {
                                                        this.set_inline_review_task(ws_id, Some(tk.clone()), cx);
                                                    });
                                                }
                                            }),
                                    );
                                }
                                menu
                            })
                            .into_any_element()
                    }
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(140.))
                        .child(Input::new(&app.diff_comment_input).small()),
                )
                .child({
                    let send_lbl = if app.inline_review_task(ws_id).is_some() {
                        "批注并打回"
                    } else {
                        "发送"
                    };
                    Button::new("diff-send-review")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::SendHorizontal)
                        .label(send_lbl)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.send_diff_review_comment(window, cx);
                        }))
                }),
        );
    }

    if let Some(diff) = &app.current_diff {
        let mut lines_box = v_flex()
            .id("diff-lines-scroll")
            .flex_1()
            .overflow_y_scroll()
            .font_family("Menlo")
            .p_2()
            .gap_0();

        let sel_lo = app
            .diff_sel_start
            .zip(app.diff_sel_end)
            .map(|(a, b)| a.min(b))
            .or(app.diff_sel_start);
        let sel_hi = app
            .diff_sel_start
            .zip(app.diff_sel_end)
            .map(|(a, b)| a.max(b))
            .or(app.diff_sel_start);

        for (idx, line) in diff.lines.iter().enumerate() {
            let line_no = line.new_line.or(line.old_line).unwrap_or(idx + 1);
            let is_selected = sel_lo
                .zip(sel_hi)
                .is_some_and(|(lo, hi)| line_no >= lo && line_no <= hi);

            let (prefix, row_bg, text_color): (&str, Hsla, Hsla) = match line.kind {
                DiffLineKind::Insert => ("+", tokens.diff_add_bg, tokens.diff_add_fg),
                DiffLineKind::Delete => ("-", tokens.diff_del_bg, tokens.diff_del_fg),
                DiffLineKind::Context => (" ", theme.transparent, theme.foreground),
            };
            let final_bg = if is_selected {
                theme.primary.opacity(0.22)
            } else {
                row_bg
            };

            let old_s = line
                .old_line
                .map(|n| format!("{n:>4}"))
                .unwrap_or_else(|| "    ".to_string());
            let new_s = line
                .new_line
                .map(|n| format!("{n:>4}"))
                .unwrap_or_else(|| "    ".to_string());

            let review_gutter = |old_side: bool, label: String, cx: &mut Context<ArbiterApp>| {
                let line_no = if old_side { line.old_line } else { line.new_line };
                let draft = line_no.zip(app.selected_diff_file.as_ref()).map(|(number, (repo, _, rel_path))| {
                    InlineReviewDraft {
                        id: uuid::Uuid::new_v4(), workspace_id: ws_id, repo: repo.clone(),
                        rel_path: rel_path.clone(), start_line: number, end_line: number,
                        snippet: line.text.trim_end_matches('\n').to_owned(), comment: String::new(),
                        created_at_unix: crate::state::orca_now(),
                        diff_origin: Some(crate::orca_overlays::DiffReviewOrigin {
                            old_side, commit: app.viewing_commit_diff.clone(),
                        }),
                    }
                });
                div().id(("diff-gutter", usize::from(!old_side))).w(px(36.)).text_xs()
                    .text_color(theme.muted_foreground).child(label)
                    .when_some(draft, |el, draft| el
                        .hover(|el| el.bg(theme.accent))
                        .on_click(cx.listener(move |app, _, window, cx| {
                            cx.stop_propagation();
                            let initial = app.diff_comment_input.read(cx).value().to_string();
                            app.begin_inline_review(draft.clone(), &initial, window, cx);
                        })))
            };
            lines_box = lines_box.child(
                h_flex()
                    .id(SharedString::from(format!("diff-ln-{idx}")))
                    .w_full()
                    .min_h(px(18.))
                    .flex_shrink_0()
                    .px_1()
                    .gap_2()
                    .bg(final_bg)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        match (this.diff_sel_start, this.diff_sel_end) {
                            (Some(_), None) => this.diff_sel_end = Some(line_no),
                            _ => {
                                this.diff_sel_start = Some(line_no);
                                this.diff_sel_end = None;
                            }
                        }
                        cx.notify();
                    }))
                    .child(review_gutter(true, old_s, cx))
                    .child(review_gutter(false, new_s, cx))
                    .child(
                        div()
                            .w(px(12.))
                            .text_xs()
                            .text_color(text_color)
                            .child(prefix),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(text_color)
                            .child(line.text.trim_end_matches('\n').to_string()),
                    ),
            );
        }
        diff_pane = diff_pane.child(lines_box);
    } else {
        diff_pane = diff_pane.child(
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(ui_tokens::empty_state_view(
                    LucideIcon::FileDiff,
                    empty_hint,
                    "点选文件预览差异与评审",
                    theme,
                )),
        );
    }

    diff_pane.into_any_element()
}

pub(crate) fn diff_side_chat_text(app: &ArbiterApp) -> Option<(String, String)> {
    let start = app.diff_sel_start?;
    let end = app.diff_sel_end.unwrap_or(start);
    let (first, last) = (start.min(end), start.max(end));
    let (mut selected, mut context) = (Vec::new(), Vec::new());
    for line in &app.current_diff.as_ref()?.lines {
        let Some(n) = line.new_line.or(line.old_line) else { continue };
        if (first.saturating_sub(20)..=last.saturating_add(20)).contains(&n) {
            let entry = line.text.trim_end_matches('\n');
            context.push(entry);
            if (first..=last).contains(&n) { selected.push(entry); }
        }
    }
    Some((selected.join("\n"), context.join("\n")))
}
