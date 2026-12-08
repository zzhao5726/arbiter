use std::path::PathBuf;

use arbiter_git::{MergeDirection, resolve_workspace_repo_targets};
use arbiter_plugin::{
    AgentQuotaCard, UsageModalTab, UsageRange, detect_native_default_model, dir_has_openspec,
    format_tokens_human, is_builtin_provider_id, resolve_effective_uninstall_cmd,
    resolve_effective_upgrade_cmd, resolve_openspec_install_cmd, resolve_openspec_uninstall_cmd,
    resolve_openspec_upgrade_cmd,
};
use arbiter_swarm::{
    AgentState, FlowCheckItem, FlowCheckKind, FlowCheckStatus, FlowMode, FlowTask,
    StageSessionPolicy, StageSlot, SwarmTaskStatus,
};
use arbiter_workspace::{BranchNamingConfig, SpecHubMode, normalize_user_path};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, Input, InputState, Textarea};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::text::{FrontmatterPlugin, TextView};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::board_view::render_board_session_selector;
use crate::state::{
    ArbiterApp, ArchiveConfirmStep, BatchMergeOutcomeStatus, BoardSubView, CliFilterTab,
    CodeSubMode, DeliverRepoSummary, DeliverScope, DiscoveryEditorViewMode,
    ExitTerminalPolicy, ForceDeleteWorkspacePrompt, GitOpsBatchMode, MainTab, NewRequirementMode,
    PendingDeleteBranchTarget, PendingExitIntent, RenameTarget, RichBriefTarget,
    compose_brief_with_attachments, is_image_preview_file, provider_supports_model_flag,
    resolve_markdown_image_source,
};
use crate::ui_tokens;
use crate::updater::{
    CURRENT_VERSION, DEFAULT_GITHUB_REPO, ReleaseChannel, current_actual_channel,
    format_bytes_human, format_speed_human,
};

/// 现代 14x14px 圆角复选框（替代粗糙的 `[✓]` / `☑` 文本字符）
pub(crate) fn render_modern_checkbox(checked: bool, theme: &Theme) -> Div {
    div()
        .w(px(14.))
        .h(px(14.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .border_1()
        .border_color(if checked { theme.primary } else { theme.input })
        .bg(if checked {
            theme.primary
        } else {
            theme.background
        })
        .when(checked, |el| {
            el.child(
                Icon::new(LucideIcon::Check)
                    .size(px(10.))
                    .text_color(theme.primary_foreground),
            )
        })
}

/// 公共右下角框体拖拽热区（常态隐形零视觉噪音，悬停时微显边角提示）
pub(crate) fn render_box_resize_grip(
    key: &'static str,
    default_size: (f32, f32),
    min_size: (f32, f32),
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> Stateful<Div> {
    let hover_color = theme.primary.opacity(0.45);
    div()
        .id(SharedString::from(format!("resize-grip-{key}")))
        .absolute()
        .right(px(3.))
        .bottom(px(3.))
        .w(px(14.))
        .h(px(14.))
        .rounded_br(px(8.))
        .cursor(CursorStyle::ResizeUpLeftDownRight)
        .hover(move |s| s.border_r_2().border_b_2().border_color(hover_color))
        .tooltip(|window, cx| Tooltip::new("按住向右下拖拽调整窗口大小").build(window, cx))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.begin_box_resize(key, ev.position, default_size, min_size);
            }),
        )
}

/// 渲染居中全局模态浮层（导入根项目 / 新建工作区 / CLI 配置管理 / CLI 编辑小窗 / 协同开发配置 / Git 分支与日志 / 更新升级）
pub fn render_modal_overlay(
    app: &mut ArbiterApp,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> Option<AnyElement> {
    if let Some(pending) = app.cli_bin_pending.take() {
        app.cli_bin_input
            .update(cx, |i, cx| i.set_value(pending, window, cx));
    }
    if std::mem::take(&mut app.pending_amend_input_clear) {
        app.amend_modal_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        app.amend_draft_has_text = false;
        app.amend_modal_attachments.clear();
        app.active_amend_draft_id = None;
    }
    if std::mem::take(&mut app.pending_discovery_input_clear) {
        app.board_discovery_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        app.board_quick_slug_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        app.board_discovery_attachments.clear();
        app.promoting_discovery_id = None;
        app.board_discovery_selected_id = None;
        app.active_discovery_draft_id = None;
    }

    if !app.show_add_project
        && !app.show_new_workspace
        && app.pending_specs_modal_project_id.is_none()
        && !app.show_new_req_modal
        && !app.show_amend_modal
        && !app.show_external_drift_diff_modal
        && !app.show_full_regenerate_confirm_modal
        && !app.show_baseline_restore_confirm
        && !app.show_deliver_modal
        && !app.show_archive_modal
        && app.force_delete_ws_confirm.is_none()
        && !app.show_project_spec_settings
        && app.pending_delete_fs_target.is_none()
        && app.rename_target.is_none()
        && app.pending_rail_delete_sessions.is_empty()
        && !app.show_cli_settings
        && !app.show_lsp_settings
        && !app.show_cli_edit_modal
        && !app.show_usage_modal
        && !app.show_sessions_modal
        && !app.show_git_ops_modal
        && app.batch_merge_summary.is_none()
        && !app.show_updater_modal
        && !app.show_about_modal
        && !app.show_unsaved_exit_modal
        && !app.show_busy_exit_modal
    {
        return None;
    }

    let card = if app.show_unsaved_exit_modal {
        render_unsaved_exit_modal(app, cx)
    } else if app.show_busy_exit_modal {
        render_busy_exit_modal(app, cx)
    } else if let Some(prompt) = app.force_delete_ws_confirm.clone() {
        render_force_delete_ws_modal(app, &prompt, cx)
    } else if app.pending_delete_fs_target.is_some() {
        render_delete_fs_target_modal(app, cx)
    } else if app.show_cli_edit_modal {
        render_cli_edit_submodal(app, cx)
    } else if !app.pending_rail_delete_sessions.is_empty() {
        render_rail_delete_session_modal(app, cx)
    } else if app.rename_target.is_some() {
        render_rename_modal(app, cx)
    } else if app.pending_specs_modal_project_id.is_some() {
        render_pending_specs_modal(app, cx)
    } else if app.show_amend_modal && app.bug_modal_open {
        render_bug_modal(app, cx)
    } else if app.show_amend_modal {
        render_amend_requirement_modal(app, cx)
    } else if app.show_full_regenerate_confirm_modal {
        render_full_regenerate_confirm_modal(app, cx)
    } else if app.show_baseline_restore_confirm {
        render_baseline_restore_confirm_modal(app, cx)
    } else if app.show_deliver_modal {
        render_deliver_modal(app, window, cx)
    } else if app.show_archive_modal {
        render_archive_modal(app, cx)
    } else if app.show_external_drift_diff_modal {
        render_external_drift_diff_modal(app, cx)
    } else if app.show_new_req_modal {
        render_new_req_modal(app, cx)
    } else if app.show_project_spec_settings {
        render_project_spec_settings_modal(app, cx)
    } else if app.show_usage_modal {
        render_usage_modal(app, cx)
    } else if app.show_sessions_modal {
        render_sessions_modal(app, cx)
    } else if app.show_add_project {
        render_add_project_modal(app, cx)
    } else if app.show_new_workspace {
        render_new_workspace_modal(app, cx)
    } else if app.show_git_ops_modal {
        render_git_ops_modal(app, cx)
    } else if app.show_updater_modal {
        render_updater_modal(app, cx)
    } else if app.show_about_modal {
        render_about_modal(app, cx)
    } else if app.show_cli_settings {
        render_cli_settings_modal(app, cx)
    } else if app.show_lsp_settings {
        crate::lsp_ui::render_lsp_settings_modal(app, cx)
    } else {
        let results = app.batch_merge_summary.clone().unwrap_or_default();
        render_batch_merge_summary_modal(&results, cx)
    };

    let attachment_preview = app
        .attachment_image_preview
        .clone()
        .map(|p| render_attachment_image_lightbox(&p, cx));
    let modal_backdrop = ui_tokens::UiTokens::from_theme(cx.theme()).modal_backdrop;
    Some(
        deferred(
            div()
                .id("arbiter-modal-backdrop")
                .occlude()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(modal_backdrop)
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        if this.attachment_image_preview.is_some() {
                            this.attachment_image_preview = None;
                        } else if this.show_cli_edit_modal {
                            this.show_cli_edit_modal = false;
                        } else {
                            this.close_all_modals();
                            this.cancel_pending_exit();
                            this.batch_merge_summary = None;
                        }
                        cx.notify();
                    }),
                )
                .child(card)
                .when_some(attachment_preview, |el, ov| el.child(ov)),
        )
        .with_priority(10)
        .into_any_element(),
    )
}

fn render_attachment_image_lightbox(
    path: &std::path::Path,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let modal_backdrop = ui_tokens::UiTokens::from_theme(&theme).modal_backdrop;
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| path.display().to_string());
    let full_path = path.display().to_string();
    let img_path = path.to_path_buf();
    div()
        .id("attachment-image-lightbox-backdrop")
        .occlude()
        .absolute()
        .inset_0()
        .bg(modal_backdrop)
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.attachment_image_preview = None;
                cx.notify();
            }),
        )
        .child(
            v_flex()
                .id("attachment-image-lightbox-card")
                .occlude()
                .w(px(860.))
                .h(px(640.))
                .max_w(px(1100.))
                .max_h(px(780.))
                .p_4()
                .gap_3()
                .rounded_xl()
                .bg(theme.popover)
                .border_1()
                .border_color(theme.border)
                .shadow_xl()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            v_flex()
                                .min_w(px(0.))
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .truncate()
                                        .child(file_name),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .truncate()
                                        .child(full_path),
                                ),
                        )
                        .child(
                            Button::new("attachment-image-lightbox-close")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::X)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.attachment_image_preview = None;
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.))
                        .w_full()
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .flex()
                        .items_center()
                        .justify_center()
                        .overflow_hidden()
                        .child(
                            img(ImageSource::from(img_path))
                                .id("attachment-image-lightbox-img")
                                .size_full()
                                .object_fit(ObjectFit::Contain),
                        ),
                ),
        )
        .into_any_element()
}

fn render_add_project_modal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let (w, h) = app.box_size("add-project", 480.0, 200.0);
    v_flex()
        .id("modal-add-project-card")
        .relative()
        .occlude()
        .w(px(w))
        .min_h(px(h))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("导入项目"),
                )
                .child(
                    Button::new("modal-add-proj-close")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_add_project = false;
                            cx.notify();
                        })),
                ),
        )
        .child(
            Button::new("modal-browse-root-dir")
                .primary()
                .with_size(Size::Medium)
                .icon(LucideIcon::FolderOpen)
                .label("浏览选择目录...")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.browse_root_project(cx);
                })),
        )
        .child(Input::new(&app.add_project_input))
        .child(
            h_flex()
                .mt_auto()
                .gap_2()
                .justify_end()
                .child(
                    Button::new("modal-add-proj-cancel")
                        .ghost()
                        .with_size(Size::Small)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_add_project = false;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("modal-add-proj-confirm")
                        .primary()
                        .with_size(Size::Small)
                        .label("导入")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.add_root_project_from_input(window, cx);
                        })),
                ),
        )
        .child(render_box_resize_grip(
            "add-project",
            (480.0, 200.0),
            (380.0, 180.0),
            &theme,
            cx,
        ))
        .into_any_element()
}

fn render_new_workspace_modal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let (w, h) = app.box_size("new-workspace", 680.0, 640.0);
    let projects = app.projects();
    let active_proj = app.active_project();
    let app_weak = cx.weak_entity();

    let proj_label = active_proj
        .as_ref()
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "未选择根项目".to_string());

    let wt_btn = Button::new("modal-ws-type-wt")
        .with_size(Size::Small)
        .label("独立 Worktree");
    let wt_btn = if app.new_ws_is_worktree {
        wt_btn.primary()
    } else {
        wt_btn.secondary()
    };

    let virt_btn = Button::new("modal-ws-type-virt")
        .with_size(Size::Small)
        .label("共享目录");
    let virt_btn = if !app.new_ws_is_worktree {
        virt_btn.primary()
    } else {
        virt_btn.secondary()
    };

    let mut card = v_flex()
        .id("modal-new-ws-card")
        .relative()
        .occlude()
        .overflow_hidden()
        .w(px(w))
        .h(px(h))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("新建工作区"),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child({
                            let app_weak_proj = app_weak.clone();
                            Button::new("modal-ws-pick-proj")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Folder)
                                .label(proj_label)
                                .dropdown_menu(move |mut menu, _window, _cx| {
                                    for proj in &projects {
                                        let pid = proj.id;
                                        let name = proj.name.clone();
                                        let selected = app_weak_proj
                                            .upgrade()
                                            .and_then(|e| e.read(_cx).active_project_id)
                                            == Some(pid);
                                        let weak = app_weak_proj.clone();
                                        menu = menu.item(
                                            PopupMenuItem::new(name).checked(selected).on_click(
                                                move |_, _, cx| {
                                                    if let Some(ent) = weak.upgrade() {
                                                        ent.update(cx, |this, cx| {
                                                            this.active_project_id = Some(pid);
                                                            this.new_ws_selected_repos.clear();
                                                            this.new_ws_primary_repo = None;
                                                            this.new_ws_ref_repos.clear();
                                                            this.new_ws_repo_base_overrides.clear();
                                                            this.new_ws_repo_branches_cache.clear();
                                                            this.new_ws_repo_branches_loading.clear();
                                                            cx.notify();
                                                        });
                                                    }
                                                },
                                            ),
                                        );
                                    }
                                    menu
                                })
                        })
                        .child(
                            Button::new("modal-new-ws-close")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::X)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_new_workspace = false;
                                    cx.notify();
                                })),
                        ),
                ),
        );

    let bind_openspec = app.new_ws_is_worktree && app.new_ws_bind_openspec;
    let raw_name = app.new_ws_name_input.read(cx).value().trim().to_string();
    let raw_desc = app
        .new_ws_change_desc_input
        .read(cx)
        .value()
        .trim()
        .to_string();
    let preview_slug = if let Some(ps) = app.new_ws_from_pending_slug.as_deref() {
        ps.to_string()
    } else if !raw_name.is_empty()
        && raw_name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        raw_name.clone()
    } else if !raw_name.is_empty() {
        arbiter_plugin::suggest_change_slug(&raw_name)
    } else if bind_openspec && !raw_desc.is_empty() {
        arbiter_plugin::suggest_change_slug(&raw_desc)
    } else {
        "change-slug".to_string()
    };
    let preview_cid_raw = app.new_ws_change_id_input.read(cx).value().trim().to_string();
    let preview_cid = (!preview_cid_raw.is_empty()).then_some(preview_cid_raw);

    card = card
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .justify_between()
                .child(
                    h_flex()
                        .gap_2()
                        .child(wt_btn.on_click(cx.listener(|this, _, _, cx| {
                            this.new_ws_is_worktree = true;
                            cx.notify();
                        })))
                        .child(virt_btn.on_click(cx.listener(|this, _, _, cx| {
                            this.new_ws_is_worktree = false;
                            cx.notify();
                        }))),
                )
                .when(app.new_ws_is_worktree, |el| {
                    el.child(
                        h_flex()
                            .id("modal-ws-bind-openspec")
                            .gap_1p5()
                            .items_center()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.new_ws_bind_openspec = !this.new_ws_bind_openspec;
                                cx.notify();
                            }))
                            .child(render_modern_checkbox(app.new_ws_bind_openspec, &theme))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .child("绑定 OpenSpec 需求"),
                            ),
                    )
                }),
        )
        .child(
            v_flex()
                .gap_1p5()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(if bind_openspec {
                            "需求名称 / Slug"
                        } else {
                            "名称"
                        }),
                )
                .child(Input::new(&app.new_ws_name_input).small()),
        );

    if app.new_ws_is_worktree {
        let needs_cid = bind_openspec
            && active_proj
                .as_ref()
                .is_some_and(|p| p.branch_naming.needs_change_id());
        if needs_cid {
            card = card.child(
                v_flex()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child("需求单号 (change_id)"),
                    )
                    .child(Input::new(&app.new_ws_change_id_input).small()),
            );
        }
        if bind_openspec && app.new_ws_from_pending_slug.is_none() {
            card = card.child(
                v_flex()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child("需求描述（可选）"),
                    )
                    .child(Textarea::new(&app.new_ws_change_desc_input).h(px(76.)).overflow_hidden().small()),
            );
        }
        card = card.child(
            v_flex()
                .gap_1p5()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child("分支覆盖（留空则按项目模板自动生成）"),
                )
                .child(Input::new(&app.new_ws_branch_input).small()),
        );

        if let Some(proj) = &active_proj {
            let filter = app
                .new_ws_repo_filter_input
                .read(cx)
                .value()
                .trim()
                .to_lowercase();
            let branch_override_val = app.new_ws_branch_input.read(cx).value().trim().to_string();
            let hub_cfg_opt = proj
                .spec_hub
                .as_ref()
                .filter(|h| bind_openspec && h.mode == SpecHubMode::BranchPr);
            let hub_repo_name_opt = hub_cfg_opt.and_then(|h| h.repo_name.clone());
            let spec_hub_name = proj.spec_hub.as_ref().and_then(|h| h.repo_name.as_deref());
            let selected_biz_names: Vec<String> = proj
                .discovered_repos
                .iter()
                .map(|r| r.name.clone())
                .filter(|n| {
                    app.new_ws_selected_repos.contains(n)
                        && spec_hub_name != Some(n.as_str())
                })
                .collect();
            let resolved_primary: Option<String> = app
                .new_ws_primary_repo
                .as_deref()
                .filter(|p| selected_biz_names.iter().any(|n| n == p))
                .map(str::to_string)
                .or_else(|| selected_biz_names.first().cloned());
            let selected_biz_count = selected_biz_names.len();
            let filtered_repos: Vec<_> = proj
                .discovered_repos
                .iter()
                .filter(|r| {
                    if hub_repo_name_opt.as_deref() == Some(r.name.as_str()) {
                        return false;
                    }
                    filter.is_empty() || r.name.to_lowercase().contains(&filter)
                })
                .collect();
            let all_filtered_names: Vec<String> =
                filtered_repos.iter().map(|r| r.name.clone()).collect();

            let mut repos_scroll = v_flex()
                .id("modal-ws-repos-scroll")
                .flex_1()
                .min_h(px(80.))
                .overflow_y_scroll()
                .p_1p5()
                .gap_1()
                .rounded_md()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border);

            if let Some(hub_cfg) = hub_cfg_opt {
                let hub_label = hub_cfg
                    .repo_name
                    .clone()
                    .or_else(|| {
                        hub_cfg
                            .path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .map(str::to_string)
                    })
                    .unwrap_or_else(|| "spec-hub".to_string());
                let hub_branch = if !branch_override_val.is_empty() {
                    branch_override_val.clone()
                } else {
                    proj.branch_naming.resolve_branch_name(
                        &preview_slug,
                        preview_cid.as_deref(),
                        &hub_label,
                        true,
                    )
                };
                let inc_hub = app.new_ws_include_spec_hub;
                let hub_repo_path = proj
                    .find_repo(&hub_label)
                    .map(|r| r.abs_path.clone())
                    .unwrap_or_else(|| hub_cfg.path.clone());
                let hub_default_base = proj
                    .find_repo(&hub_label)
                    .map(|r| proj.resolve_base_branch(r))
                    .unwrap_or_else(|| "默认分支".to_string());
                let hub_override = app.new_ws_repo_base_overrides.get(&hub_label).cloned();
                let hub_is_git = hub_cfg.repo_name.is_some() || hub_cfg.path.join(".git").exists();
                let hub_picker = if hub_is_git {
                    Some(render_new_ws_base_branch_picker(
                        "modal-pick-spechub-base".into(),
                        hub_label.clone(),
                        hub_repo_path,
                        hub_default_base,
                        hub_override,
                        true,
                        app.new_ws_branch_filter_input.clone(),
                        app_weak.clone(),
                        cx,
                    ))
                } else {
                    None
                };
                repos_scroll = repos_scroll.child(
                    h_flex()
                        .id("modal-pick-spechub-repo")
                        .flex_shrink_0()
                        .px_2()
                        .py_1()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .rounded_sm()
                        .cursor_pointer()
                        .bg(if inc_hub {
                            theme.primary.opacity(0.14)
                        } else {
                            theme.transparent
                        })
                        .border_b_1()
                        .border_color(theme.border)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.new_ws_include_spec_hub = !this.new_ws_include_spec_hub;
                            cx.notify();
                        }))
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(render_modern_checkbox(inc_hub, &theme))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child(format!("需求总仓 · {hub_label}")),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .when_some(hub_picker, |el, picker| el.child(picker))
                                .child(
                                    div()
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(theme.primary)
                                        .child(format!("→ {hub_branch}")),
                                ),
                        ),
                );
            }

            if filtered_repos.is_empty() {
                repos_scroll = repos_scroll.child(
                    div()
                        .p_2()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("没有匹配的子仓库"),
                );
            } else {
                for repo in filtered_repos {
                    let rname = repo.name.clone();
                    let selected = app.new_ws_selected_repos.contains(&rname);
                    let is_biz_repo = spec_hub_name != Some(rname.as_str());
                    let is_primary =
                        selected && is_biz_repo && resolved_primary.as_deref() == Some(rname.as_str());
                    let is_ref =
                        !selected && is_biz_repo && app.new_ws_ref_repos.contains(&rname);
                    let rname_click = rname.clone();
                    let rname_prim = rname.clone();
                    let rname_ref = rname.clone();
                    let target_branch = if !branch_override_val.is_empty() {
                        branch_override_val.clone()
                    } else if bind_openspec {
                        proj.branch_naming.resolve_branch_name(
                            &preview_slug,
                            preview_cid.as_deref(),
                            &rname,
                            false,
                        )
                    } else {
                        preview_slug.clone()
                    };
                    let base_branch = proj.resolve_base_branch(repo);
                    let base_override = app.new_ws_repo_base_overrides.get(&rname).cloned();
                    let repo_picker = render_new_ws_base_branch_picker(
                        SharedString::from(format!("modal-pick-base-{rname}")),
                        rname.clone(),
                        repo.abs_path.clone(),
                        base_branch,
                        base_override,
                        false,
                        app.new_ws_branch_filter_input.clone(),
                        app_weak.clone(),
                        cx,
                    );
                    repos_scroll = repos_scroll.child(
                        h_flex()
                            .id(SharedString::from(format!("modal-pick-repo-{rname}")))
                            .flex_shrink_0()
                            .px_2()
                            .py_1()
                            .gap_2()
                            .items_center()
                            .justify_between()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(if selected {
                                theme.primary.opacity(0.18)
                            } else {
                                theme.transparent
                            })
                            .hover(|s| s.bg(theme.accent.opacity(0.6)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.new_ws_selected_repos.contains(&rname_click) {
                                    this.new_ws_selected_repos.remove(&rname_click);
                                    if this.new_ws_primary_repo.as_deref()
                                        == Some(rname_click.as_str())
                                    {
                                        this.new_ws_primary_repo = None;
                                    }
                                } else {
                                    this.new_ws_selected_repos.insert(rname_click.clone());
                                    this.new_ws_ref_repos.remove(&rname_click);
                                }
                                cx.notify();
                            }))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(render_modern_checkbox(selected, &theme))
                                    .child(
                                        div().text_xs().text_color(theme.foreground).child(rname.clone()),
                                    )
                                    .when(bind_openspec && selected && is_biz_repo && selected_biz_count >= 2, |el| {
                                        el.child(
                                            Button::new(SharedString::from(format!(
                                                "modal-set-primary-{rname_prim}"
                                            )))
                                            .with_size(Size::XSmall)
                                            .when(is_primary, |b| b.primary().label("★ 主仓"))
                                            .when(!is_primary, |b| b.ghost().label("设为主仓"))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.new_ws_primary_repo =
                                                    Some(rname_prim.clone());
                                                cx.notify();
                                            })),
                                        )
                                    }),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .when(bind_openspec && !selected && is_biz_repo, |el| {
                                        el.child(
                                            Button::new(SharedString::from(format!(
                                                "modal-toggle-ref-{rname_ref}"
                                            )))
                                            .with_size(Size::XSmall)
                                            .when(is_ref, |b| b.primary().label("✓ 参考"))
                                            .when(!is_ref, |b| b.ghost().label("只读参考"))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                if !this.new_ws_ref_repos.remove(&rname_ref) {
                                                    this.new_ws_ref_repos.insert(rname_ref.clone());
                                                }
                                                cx.notify();
                                            })),
                                        )
                                    })
                                    .child(repo_picker)
                                    .when(bind_openspec, |el| {
                                        el.child(
                                            div()
                                                .font_family("Menlo")
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(format!("→ {target_branch}")),
                                        )
                                    }),
                            ),
                    );
                }
            }

            card = card.child(
                v_flex()
                    .flex_1()
                    .min_h(px(100.))
                    .gap_1p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(format!(
                                        "子仓库 ({}/{})",
                                        app.new_ws_selected_repos.len(),
                                        proj.discovered_repos.len()
                                    )),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .child(Input::new(&app.new_ws_repo_filter_input).small()),
                            )
                            .child(
                                Button::new("modal-ws-select-all")
                                    .secondary()
                                    .with_size(Size::XSmall)
                                    .label("全选")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        for name in &all_filtered_names {
                                            this.new_ws_selected_repos.insert(name.clone());
                                            this.new_ws_ref_repos.remove(name);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("modal-ws-clear-all")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .label("清空")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.new_ws_selected_repos.clear();
                                        this.new_ws_primary_repo = None;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(repos_scroll),
            );
        }
    }

    card = card
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child("固定提示词注入（可选，新建终端自动注入）"),
                )
                .child(Textarea::new(&app.new_ws_prompt_input).h(px(76.)).overflow_hidden().small())
                .child(
                    div()
                        .w_full()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(
                            "支持变量: {{project_name}}  {{workspace_name}}  {{agent_name}}  {{cwd}}",
                        ),
                ),
        )
        .child(
            h_flex()
                .mt_auto()
                .gap_2()
                .justify_end()
                .child(
                    Button::new("modal-new-ws-cancel")
                        .ghost()
                        .with_size(Size::Small)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_new_workspace = false;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("modal-new-ws-confirm")
                        .primary()
                        .with_size(Size::Small)
                        .label("创建工作区")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.create_workspace_from_modal(window, cx);
                        })),
                ),
        )
        .child(render_box_resize_grip(
            "new-workspace",
            (680.0, 640.0),
            (520.0, 460.0),
            &theme,
            cx,
        ));

    card.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_new_ws_base_branch_picker(
    id: SharedString,
    repo_key: String,
    repo_path: std::path::PathBuf,
    default_base: String,
    selected_override: Option<String>,
    is_spec_hub: bool,
    filter_input: Entity<InputState>,
    app_weak: gpui::WeakEntity<ArbiterApp>,
    cx: &App,
) -> AnyElement {
    let has_override = selected_override
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty() && s != default_base);
    let display_base = selected_override
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| default_base.clone());
    let filter_focus_handle = filter_input.read(cx).focus_handle(cx);
    let filter_for_open = filter_input.clone();
    let repo_for_open = repo_path.clone();
    let weak_for_open = app_weak.clone();

    let trigger_btn = Button::new(SharedString::from(format!("{id}-btn")))
        .with_size(Size::XSmall)
        .label(format!("{display_base} ▾"));
    let trigger_btn = if has_override {
        trigger_btn.secondary()
    } else {
        trigger_btn.ghost()
    };

    div()
        .id(SharedString::from(format!("{id}-wrap")))
        .flex_shrink_0()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            Popover::new(id.clone())
                .anchor(Anchor::TopRight)
                .p_2()
                .w(px(280.))
                .track_focus(&filter_focus_handle)
                .trigger(trigger_btn)
                .on_open_change(move |open, window, cx| {
                    if *open {
                        filter_for_open.update(cx, |input, cx| {
                            input.set_value("", window, cx);
                            input.focus(window, cx);
                        });
                        if let Some(ent) = weak_for_open.upgrade() {
                            ent.update(cx, |this, cx| {
                                this.ensure_new_ws_repo_branches_loaded(
                                    repo_for_open.clone(),
                                    cx,
                                );
                            });
                        }
                    }
                })
                .content(move |_, _, cx| {
                    let theme = cx.theme().clone();
                    let tokens = ui_tokens::UiTokens::from_theme(&theme);
                    let raw_query = filter_input.read(cx).value().to_string();
                    let query_terms: Vec<String> = raw_query
                        .split_whitespace()
                        .map(|s| s.to_ascii_lowercase())
                        .collect();
                    let matches_query = |branch: &str| -> bool {
                        if query_terms.is_empty() {
                            return true;
                        }
                        let lower = branch.to_ascii_lowercase();
                        query_terms.iter().all(|t| lower.contains(t.as_str()))
                    };

                    let (cached_branches, is_loading) = app_weak
                        .upgrade()
                        .map(|ent| {
                            let app_ref = ent.read(cx);
                            (
                                app_ref.new_ws_repo_branches_cache.get(&repo_path).cloned(),
                                app_ref.new_ws_repo_branches_loading.contains(&repo_path),
                            )
                        })
                        .unwrap_or((None, false));

                    let has_query = !raw_query.trim().is_empty();
                    let filter_clear = filter_input.clone();
                    let search_bar = h_flex()
                        .gap_1()
                        .items_center()
                        .pb_1p5()
                        .child(div().flex_1().child(Input::new(&filter_input).small()))
                        .when(has_query, |el| {
                            el.child(
                                Button::new(SharedString::from(format!("{id}-clear")))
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
                        });

                    let mut list_col = v_flex()
                        .id(SharedString::from(format!("{id}-scroll")))
                        .max_h(px(260.))
                        .overflow_y_scroll()
                        .gap(px(2.));

                    if has_override && matches_query(&default_base) {
                        let key_reset = repo_key.clone();
                        let weak_reset = app_weak.clone();
                        list_col = list_col.child(
                            h_flex()
                                .id(SharedString::from(format!("{id}-reset")))
                                .h(px(24.))
                                .flex_shrink_0()
                                .px_2()
                                .items_center()
                                .rounded(px(4.))
                                .cursor_pointer()
                                .hover(|s| s.bg(tokens.row_hover))
                                .text_xs()
                                .text_color(theme.primary)
                                .child(format!("恢复默认 ({default_base})"))
                                .on_click(cx.listener(move |state, _, window, cx| {
                                    state.dismiss(window, cx);
                                    if let Some(ent) = weak_reset.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.new_ws_repo_base_overrides.remove(&key_reset);
                                            cx.notify();
                                        });
                                    }
                                })),
                        );
                    }

                    if is_loading && cached_branches.is_none() {
                        list_col = list_col.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("正在加载分支..."),
                        );
                    } else {
                        let (locals, remotes) = cached_branches.unwrap_or_default();
                        let filtered_locals: Vec<String> = locals
                            .into_iter()
                            .filter(|b| matches_query(b))
                            .collect();
                        let filtered_remotes: Vec<String> = remotes
                            .into_iter()
                            .filter(|b| matches_query(b))
                            .collect();

                        if filtered_locals.is_empty() && filtered_remotes.is_empty() {
                            list_col = list_col.child(
                                div()
                                    .px_2()
                                    .py_2()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("未找到匹配分支"),
                            );
                        } else {
                            for (group_title, group_prefix, items) in [
                                ("本地分支", "loc", filtered_locals),
                                ("远端分支", "rem", filtered_remotes),
                            ] {
                                if items.is_empty() {
                                    continue;
                                }
                                list_col = list_col.child(
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.muted_foreground)
                                        .child(group_title.to_string()),
                                );
                                for (idx, br) in items.into_iter().enumerate() {
                                    let is_cur = br == display_base;
                                    let br_tip = br.clone();
                                    let br_pick = br.clone();
                                    let key_pick = repo_key.clone();
                                    let def_pick = default_base.clone();
                                    let weak_pick = app_weak.clone();
                                    list_col = list_col.child(
                                        h_flex()
                                            .id(SharedString::from(format!(
                                                "{id}-{group_prefix}-{idx}"
                                            )))
                                            .h(px(24.))
                                            .flex_shrink_0()
                                            .px_2()
                                            .gap_1p5()
                                            .items_center()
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
                                                Tooltip::new(br_tip.clone()).build(window, cx)
                                            })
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
                                                div()
                                                    .flex_1()
                                                    .min_w(px(0.))
                                                    .truncate()
                                                    .font_family("Menlo")
                                                    .text_xs()
                                                    .text_color(if is_cur {
                                                        theme.primary
                                                    } else {
                                                        theme.foreground
                                                    })
                                                    .child(br),
                                            )
                                            .on_click(cx.listener(
                                                move |state, _, window, cx| {
                                                    state.dismiss(window, cx);
                                                    if let Some(ent) = weak_pick.upgrade() {
                                                        ent.update(cx, |this, cx| {
                                                            if br_pick == def_pick {
                                                                this.new_ws_repo_base_overrides
                                                                    .remove(&key_pick);
                                                            } else {
                                                                this.new_ws_repo_base_overrides
                                                                    .insert(
                                                                        key_pick.clone(),
                                                                        br_pick.clone(),
                                                                    );
                                                            }
                                                            if is_spec_hub {
                                                                this.new_ws_include_spec_hub = true;
                                                            } else {
                                                                this.new_ws_selected_repos
                                                                    .insert(key_pick.clone());
                                                                this.new_ws_ref_repos
                                                                    .remove(&key_pick);
                                                            }
                                                            cx.notify();
                                                        });
                                                    }
                                                },
                                            )),
                                    );
                                }
                            }
                        }
                    }

                    v_flex().w_full().child(search_bar).child(list_col)
                }),
        )
        .into_any_element()
}

/// Agent 与 CLI 工具管理弹窗（内置 16 种工具 + 自定义扩展 + 新版本识别 + 原生安装/升级/卸载）
fn render_cli_settings_modal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let (w, h) = app.box_size("cli-settings", 780.0, 600.0);
    let mut statuses = app.plugin_host.all_providers_status();
    statuses.sort_by(|(pa, path_a), (pb, path_b)| {
        path_b
            .is_some()
            .cmp(&path_a.is_some())
            .then_with(|| pa.name.to_ascii_lowercase().cmp(&pb.name.to_ascii_lowercase()))
            .then_with(|| pa.id.to_ascii_lowercase().cmp(&pb.id.to_ascii_lowercase()))
    });
    let total_cnt = statuses.len();
    let installed_cnt = statuses.iter().filter(|(_, p)| p.is_some()).count();
    let not_installed_cnt = total_cnt.saturating_sub(installed_cnt);
    let updatable_cnt = app.updatable_cli_count();

    let mut list_box = v_flex()
        .p_2()
        .gap_1p5()
        .rounded_lg()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border);

    let mut rendered_rows = 0usize;
    for (provider, detected_path) in statuses {
        let installed = detected_path.is_some();
        match app.cli_filter_tab {
            CliFilterTab::All => {}
            CliFilterTab::Installed if !installed => continue,
            CliFilterTab::NotInstalled if installed => continue,
            _ => {}
        }
        rendered_rows += 1;

        let p_for_edit = provider.clone();
        let pid_toggle = provider.id.clone();
        let pid_del = provider.id.clone();
        let pid_install = provider.id.clone();
        let pid_upgrade = provider.id.clone();
        let pid_reupgrade = provider.id.clone();
        let pid_uninstall = provider.id.clone();
        let pname_term = provider.name.clone();
        let install_cmd_term = provider.install_cmd.clone();
        let effective_upgrade_cmd = resolve_effective_upgrade_cmd(&provider);
        let effective_uninstall_cmd = resolve_effective_uninstall_cmd(&provider);
        let has_install = provider
            .install_cmd
            .as_ref()
            .is_some_and(|s| !s.trim().is_empty());
        let has_upgrade = effective_upgrade_cmd.is_some();
        let has_uninstall = effective_uninstall_cmd.is_some();
        let is_builtin = is_builtin_provider_id(&provider.id);
        let next_enabled = !provider.enabled;

        let ver_status = app.cli_version_statuses.get(&provider.id).cloned();
        let version_str = ver_status
            .as_ref()
            .map(|s| s.current_clean.clone())
            .or_else(|| app.cli_versions.get(&provider.id).cloned());
        let update_available = ver_status.as_ref().is_some_and(|s| s.update_available);
        let latest_clean = ver_status.as_ref().and_then(|s| s.latest_clean.clone());
        let known_up_to_date =
            installed && provider.enabled && !update_available && latest_clean.is_some();

        let busy_this = app
            .cli_task_busy
            .as_ref()
            .is_some_and(|(id, _)| id == &provider.id);
        let any_busy = app.cli_task_busy.is_some();

        let (status_icon, status_text, status_color) = if !provider.enabled {
            (
                LucideIcon::CircleAlert,
                "已禁用",
                ui_tokens::semantic_warning(&theme),
            )
        } else if installed {
            (
                LucideIcon::CircleCheck,
                "已安装",
                ui_tokens::semantic_success(&theme),
            )
        } else {
            (LucideIcon::CircleAlert, "未安装", theme.muted_foreground)
        };

        let (agent_icon, agent_color) = ui_tokens::provider_icon_and_color(&provider.id, &theme);

        list_box =
            list_box.child(
                h_flex()
                    .flex_shrink_0()
                    .px_3()
                    .py_2()
                    .gap_2p5()
                    .items_center()
                    .justify_between()
                    .rounded_md()
                    .bg(ui_tokens::card_surface_bg(&theme))
                    .border_1()
                    .border_color(if update_available {
                        ui_tokens::semantic_success(&theme).opacity(0.45)
                    } else {
                        theme.border
                    })
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap_2p5()
                            .items_center()
                            .child(
                                div()
                                    .w(px(28.))
                                    .h(px(28.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_md()
                                    .bg(if installed {
                                        agent_color.opacity(0.14)
                                    } else {
                                        theme.secondary
                                    })
                                    .border_1()
                                    .border_color(if installed {
                                        agent_color.opacity(0.28)
                                    } else {
                                        theme.border
                                    })
                                    .child(agent_icon.size(px(14.)).text_color(if installed {
                                        agent_color
                                    } else {
                                        theme.muted_foreground
                                    })),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .gap_0p5()
                                    .child(
                                        h_flex()
                                            .gap_1p5()
                                            .items_center()
                                            .flex_wrap()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.foreground)
                                                    .truncate()
                                                    .child(provider.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .px_1()
                                                    .rounded(px(4.))
                                                    .bg(theme.secondary)
                                                    .font_family("Menlo")
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(provider.id.clone()),
                                            )
                                            .when_some(version_str, |el, ver| {
                                                el.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .px_1p5()
                                                        .rounded(px(4.))
                                                        .bg(theme.primary.opacity(0.1))
                                                        .font_family("Menlo")
                                                        .text_xs()
                                                        .text_color(theme.primary)
                                                        .child(if ver.starts_with('v') {
                                                            ver
                                                        } else {
                                                            format!("v{ver}")
                                                        }),
                                                )
                                            })
                                            .when(update_available, |el| {
                                                let latest_lbl = latest_clean
                                                    .as_deref()
                                                    .map(|v| format!("有新版本 v{v}"))
                                                    .unwrap_or_else(|| "有新版本".to_string());
                                                let ok_color = ui_tokens::semantic_success(&theme);
                                                el.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .px_1p5()
                                                        .rounded(px(4.))
                                                        .bg(ok_color.opacity(0.15))
                                                        .font_family("Menlo")
                                                        .text_xs()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(ok_color)
                                                        .child(latest_lbl),
                                                )
                                            })
                                            .when(known_up_to_date, |el| {
                                                el.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child("已是最新"),
                                                )
                                            })
                                            .child(
                                                h_flex()
                                                    .flex_shrink_0()
                                                    .gap_1()
                                                    .items_center()
                                                    .child(
                                                        Icon::new(status_icon)
                                                            .size(px(12.))
                                                            .text_color(status_color),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(status_color)
                                                            .child(status_text),
                                                    ),
                                            ),
                                    )
                                    .when(!provider.description.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .truncate()
                                                .child(provider.description.clone()),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_1()
                            .items_center()
                            .when(!installed && has_install, |el| {
                                let cmd_for_term = install_cmd_term.clone().unwrap_or_default();
                                let pname_for_term = pname_term.clone();
                                el.child(
                                    Button::new(SharedString::from(format!(
                                        "cli-install-{}",
                                        provider.id
                                    )))
                                    .primary()
                                    .with_size(Size::XSmall)
                                    .disabled(any_busy)
                                    .icon(LucideIcon::Plus)
                                    .label(if busy_this { "安装中..." } else { "安装" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.run_cli_install_or_upgrade(
                                            pid_install.clone(),
                                            false,
                                            cx,
                                        );
                                    })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "cli-term-install-{}",
                                        provider.id
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Terminal)
                                    .tooltip("打开工作区终端并预填安装命令")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.run_cli_cmd_in_terminal(
                                            pname_for_term.clone(),
                                            cmd_for_term.clone(),
                                            window,
                                            cx,
                                        );
                                    })),
                                )
                            })
                            .when(installed && has_upgrade && update_available, |el| {
                                let upgrade_cmd_for_term =
                                    effective_upgrade_cmd.clone().unwrap_or_default();
                                let pname_for_upgrade_term = pname_term.clone();
                                el.child(
                                    Button::new(SharedString::from(format!(
                                        "cli-upgrade-{}",
                                        provider.id
                                    )))
                                    .primary()
                                    .with_size(Size::XSmall)
                                    .disabled(any_busy)
                                    .icon(LucideIcon::CircleArrowUp)
                                    .label(if busy_this { "升级中..." } else { "升级" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.run_cli_install_or_upgrade(
                                            pid_upgrade.clone(),
                                            true,
                                            cx,
                                        );
                                    })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "cli-term-upgrade-{}",
                                        provider.id
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Terminal)
                                    .tooltip("打开工作区终端并预填升级命令")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.run_cli_cmd_in_terminal(
                                            pname_for_upgrade_term.clone(),
                                            upgrade_cmd_for_term.clone(),
                                            window,
                                            cx,
                                        );
                                    })),
                                )
                            })
                            .when(installed && has_upgrade && !update_available, |el| {
                                let tip = if known_up_to_date {
                                    "已是最新版本（点击可强制重新执行升级）"
                                } else {
                                    "手动执行升级命令"
                                };
                                el.child(
                                    Button::new(SharedString::from(format!(
                                        "cli-reupgrade-{}",
                                        provider.id
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .disabled(any_busy)
                                    .icon(LucideIcon::RotateCw)
                                    .tooltip(tip)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.run_cli_install_or_upgrade(
                                            pid_reupgrade.clone(),
                                            true,
                                            cx,
                                        );
                                    })),
                                )
                            })
                            .child(
                                Button::new(SharedString::from(format!(
                                    "cli-edit-{}",
                                    provider.id
                                )))
                                .secondary()
                                .with_size(Size::XSmall)
                                .label("编辑")
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.edit_cli_provider(&p_for_edit, window, cx);
                                    },
                                )),
                            )
                            .when(installed, |el| {
                                el.child(
                                    Button::new(SharedString::from(format!(
                                        "cli-toggle-{}",
                                        provider.id
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .label(if provider.enabled { "禁用" } else { "启用" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_cli_provider_enabled(
                                            pid_toggle.clone(),
                                            next_enabled,
                                            cx,
                                        );
                                    })),
                                )
                            })
                            .when(installed && has_uninstall, |el| {
                                el.child(
                                    Button::new(SharedString::from(format!(
                                        "cli-uninstall-{}",
                                        provider.id
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .disabled(any_busy)
                                    .icon(LucideIcon::Trash)
                                    .tooltip("卸载该 CLI 工具")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.request_cli_uninstall(pid_uninstall.clone(), cx);
                                    })),
                                )
                            })
                            .when(!is_builtin, |el| {
                                el.child(
                                    Button::new(SharedString::from(format!(
                                        "cli-del-{}",
                                        provider.id
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .label("删除配置")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.delete_or_disable_cli_provider(pid_del.clone(), cx);
                                    })),
                                )
                            }),
                    ),
            );
    }

    if rendered_rows == 0 {
        list_box = list_box.child(
            div()
                .p_4()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("当前筛选条件下暂无工具"),
        );
    }

    let filter_bar = h_flex()
        .p(px(2.))
        .rounded(px(7.))
        .bg(theme.secondary)
        .gap(px(2.))
        .child({
            let active = app.cli_filter_tab == CliFilterTab::All;
            div()
                .id("cli-filter-all")
                .px_2p5()
                .py_1()
                .rounded(px(5.))
                .text_xs()
                .cursor_pointer()
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .bg(if active {
                    theme.background
                } else {
                    theme.transparent
                })
                .text_color(if active {
                    theme.foreground
                } else {
                    theme.muted_foreground
                })
                .when(active, |el| el.shadow_xs())
                .child(format!("全部 ({total_cnt})"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.cli_filter_tab = CliFilterTab::All;
                    cx.notify();
                }))
        })
        .child({
            let active = app.cli_filter_tab == CliFilterTab::Installed;
            div()
                .id("cli-filter-installed")
                .px_2p5()
                .py_1()
                .rounded(px(5.))
                .text_xs()
                .cursor_pointer()
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .bg(if active {
                    theme.background
                } else {
                    theme.transparent
                })
                .text_color(if active {
                    theme.foreground
                } else {
                    theme.muted_foreground
                })
                .when(active, |el| el.shadow_xs())
                .child(format!("已安装 ({installed_cnt})"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.cli_filter_tab = CliFilterTab::Installed;
                    cx.notify();
                }))
        })
        .child({
            let active = app.cli_filter_tab == CliFilterTab::NotInstalled;
            div()
                .id("cli-filter-missing")
                .px_2p5()
                .py_1()
                .rounded(px(5.))
                .text_xs()
                .cursor_pointer()
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .bg(if active {
                    theme.background
                } else {
                    theme.transparent
                })
                .text_color(if active {
                    theme.foreground
                } else {
                    theme.muted_foreground
                })
                .when(active, |el| el.shadow_xs())
                .child(format!("未安装 ({not_installed_cnt})"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.cli_filter_tab = CliFilterTab::NotInstalled;
                    cx.notify();
                }))
        });

    let mut card = v_flex()
        .id("modal-cli-settings-card")
        .relative()
        .occlude()
        .w(px(w))
        .h(px(h))
        .p_5()
        .gap_2p5()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .w_full()
                .justify_between()
                .items_start()
                .gap_3()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_0p5()
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("Agent 与 CLI 工具管理"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child("内置 16 种常用 CLI Agent，支持新版本自动识别、按需升级与一键卸载"),
                        ),
                )
                .child(
                    div().flex_shrink_0().child(
                        Button::new("modal-cli-close")
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::X)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_cli_settings = false;
                                cx.notify();
                            })),
                    ),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .justify_between()
                .items_center()
                .gap_2()
                .child(filter_bar)
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1p5()
                        .items_center()
                        .child(
                            Button::new("modal-cli-add-new")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Plus)
                                .label("新增 CLI")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_new_cli_modal(window, cx);
                                })),
                        )
                        .child({
                            let btn = Button::new("modal-cli-upgrade-all")
                                .with_size(Size::XSmall)
                                .disabled(updatable_cnt == 0 || app.cli_task_busy.is_some())
                                .icon(LucideIcon::CircleArrowUp);
                            let btn = if updatable_cnt > 0 {
                                btn.primary()
                                    .label(format!("一键升级 ({updatable_cnt})"))
                                    .tooltip("仅升级检测到新版本的已安装 CLI 工具，绝不重复全量重装")
                            } else {
                                btn.secondary()
                                    .label("全部已是最新")
                                    .tooltip("当前已启用 CLI 未检测到可用新版本")
                            };
                            btn.on_click(cx.listener(|this, _, _, cx| {
                                this.run_cli_upgrade_all(cx);
                            }))
                        })
                        .child(
                            Button::new("modal-cli-recheck")
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(app.cli_checking_updates)
                                .icon(LucideIcon::RefreshCw)
                                .label(if app.cli_checking_updates { "检测中..." } else { "检测更新" })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.refresh_cli_detection(cx);
                                })),
                        ),
                ),
        );

    if let Some((_, un_name, un_cmd)) = app.pending_uninstall_cli.clone() {
        let danger = ui_tokens::semantic_danger(&theme);
        card = card.child(
            v_flex()
                .px_3()
                .py_2()
                .gap_1p5()
                .rounded_md()
                .bg(ui_tokens::banner_danger_bg(&theme))
                .border_1()
                .border_color(danger.opacity(0.4))
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(danger)
                                .child(format!(
                                    "确认卸载 {un_name}？此操作将移除该 CLI 本地程序："
                                )),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .gap_1()
                                .items_center()
                                .child(
                                    Button::new("cli-uninstall-cancel")
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .label("取消")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.pending_uninstall_cli = None;
                                            cx.notify();
                                        })),
                                )
                                .child({
                                    let term_name = un_name.clone();
                                    let term_cmd = un_cmd.clone();
                                    Button::new("cli-uninstall-term")
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::Terminal)
                                        .label("在终端运行")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.pending_uninstall_cli = None;
                                            this.run_cli_cmd_in_terminal(
                                                term_name.clone(),
                                                term_cmd.clone(),
                                                window,
                                                cx,
                                            );
                                        }))
                                })
                                .child(
                                    Button::new("cli-uninstall-confirm")
                                        .danger()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::Trash)
                                        .label("确认卸载")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_cli_uninstall(cx);
                                        })),
                                ),
                        ),
                )
                .child(
                    div()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(un_cmd),
                ),
        );
    }

    if let Some((_, busy_msg)) = &app.cli_task_busy {
        card = card.child(
            h_flex()
                .px_3()
                .py_1p5()
                .gap_2()
                .items_center()
                .rounded_md()
                .bg(theme.primary.opacity(0.1))
                .border_1()
                .border_color(theme.primary.opacity(0.25))
                .child(
                    Icon::new(LucideIcon::RefreshCw)
                        .size(px(13.))
                        .text_color(theme.primary),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(busy_msg.clone()),
                ),
        );
    }

    if let Some((is_err, title, log)) = &app.cli_task_log {
        let color = if *is_err {
            ui_tokens::semantic_danger(&theme)
        } else {
            ui_tokens::semantic_success(&theme)
        };
        let failed_cmd_opt = if *is_err {
            app.cli_last_failed_cmd.clone()
        } else {
            None
        };
        card = card.child(
            v_flex()
                .p_2()
                .gap_1()
                .rounded_md()
                .border_1()
                .border_color(color.opacity(0.3))
                .bg(if *is_err {
                    ui_tokens::banner_danger_bg(&theme)
                } else {
                    ui_tokens::card_surface_bg(&theme)
                })
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color)
                                .truncate()
                                .child(title.clone()),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .flex_shrink_0()
                                .when_some(failed_cmd_opt, |el, (pname_f, cmd_f)| {
                                    el.child(
                                        Button::new("modal-cli-log-run-term")
                                            .secondary()
                                            .with_size(Size::XSmall)
                                            .icon(LucideIcon::Terminal)
                                            .label("在终端运行")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.run_cli_cmd_in_terminal(
                                                    pname_f.clone(),
                                                    cmd_f.clone(),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                })
                                .child(
                                    Button::new("modal-cli-log-close")
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::X)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cli_task_log = None;
                                            this.cli_last_failed_cmd = None;
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("modal-cli-task-log-scroll")
                        .max_h(px(140.))
                        .overflow_y_scroll()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(log.clone()),
                ),
        );
    }

    let body_scroll = v_flex()
        .id("modal-cli-body-scroll")
        .flex_1()
        .min_h(px(120.))
        .overflow_y_scroll()
        .gap_2p5()
        .child(render_openspec_engine_card(app, &theme, cx))
        .child(render_global_stage_routes_card(app, &theme, cx))
        .child(list_box);

    card.child(body_scroll)
        .child(render_box_resize_grip(
            "cli-settings",
            (780.0, 600.0),
            (540.0, 360.0),
            &theme,
            cx,
        ))
        .into_any_element()
}

/// 核心协同引擎 OpenSpec CLI 一键安装 / 升级 / 卸载卡片
fn render_global_stage_routes_card(
    app: &ArbiterApp,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let ai_providers: Vec<_> = app
        .plugin_host
        .available_providers()
        .into_iter()
        .filter(|p| p.id != "shell")
        .collect();
    let preferred_name = ai_providers
        .iter()
        .find(|p| p.id == app.selected_provider_id)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| app.selected_provider_id.clone());

    let mut rows_col = v_flex().w_full().gap_1p5();
    for (idx, slot) in StageSlot::ALL.into_iter().enumerate() {
        let slot_cfg = app.global_stage_routes.slot(slot).clone();
        let slot_label = match slot {
            StageSlot::Planning => "规划 (planning)",
            StageSlot::Critic => "挑刺审查 (critic)",
            StageSlot::Implement => "实施 (implement)",
        };
        let provider_label = slot_cfg
            .provider_id
            .as_deref()
            .map(|pid| {
                ai_providers
                    .iter()
                    .find(|p| p.id == pid)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| pid.to_string())
            })
            .unwrap_or_else(|| "跟随首选 Agent".to_string());
        let effective_provider = app.resolve_stage_effective_provider_for_ui(None, slot);
        let supports_model = effective_provider
            .as_ref()
            .is_some_and(provider_supports_model_flag);
        let native_hint = effective_provider
            .as_ref()
            .and_then(|p| detect_native_default_model(&p.id));
        let policy_label = match slot_cfg.session_policy {
            StageSessionPolicy::NewSession => "新建干净会话",
            StageSessionPolicy::ReusePhase => "复用同阶段会话",
        };
        let policy_tooltip = match slot_cfg.session_policy {
            StageSessionPolicy::NewSession => "每次派发新建独立干净会话；点击切换为复用同阶段在线会话",
            StageSessionPolicy::ReusePhase => "优先复用同阶段标签的最近活跃在线会话；点击切换为新建干净会话",
        };

        let weak_prov = cx.entity().downgrade();
        let providers_for_menu = ai_providers.clone();
        let preferred_for_menu = preferred_name.clone();
        let cur_pid = slot_cfg.provider_id.clone();

        let model_cell = if supports_model {
            let tip_text = native_hint
                .as_deref()
                .map(|m| format!("模型覆写（留空则使用本机 CLI 默认: {m}）"))
                .unwrap_or_else(|| "模型覆写（留空则跟随本机 CLI 默认配置）".to_string());
            h_flex()
                .flex_1()
                .min_w(px(150.))
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .id(SharedString::from(format!("global-stage-model-wrap-{}", slot.as_tag())))
                        .flex_1()
                        .tooltip(move |window, cx| Tooltip::new(tip_text.clone()).build(window, cx))
                        .child(Input::new(&app.global_stage_model_inputs[idx]).small()),
                )
                .when_some(
                    native_hint.filter(|_| slot_cfg.model.as_deref().is_none_or(|s| s.trim().is_empty())),
                    |this, hint| {
                        this.child(
                            div()
                                .max_w(px(120.))
                                .truncate()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("默认 {hint}")),
                        )
                    },
                )
                .into_any_element()
        } else {
            h_flex()
                .id(SharedString::from(format!(
                    "global-stage-model-disabled-{}",
                    slot.as_tag()
                )))
                .flex_1()
                .min_w(px(150.))
                .h(px(24.))
                .px_2()
                .items_center()
                .rounded_md()
                .bg(theme.secondary.opacity(0.35))
                .border_1()
                .border_color(theme.border.opacity(0.6))
                .text_xs()
                .text_color(theme.muted_foreground)
                .tooltip(|window, cx| {
                    Tooltip::new("该 CLI 未声明 model_flag，已禁用模型覆写并跟随 CLI 默认配置")
                        .build(window, cx)
                })
                .child("跟随 CLI 默认配置")
                .into_any_element()
        };

        rows_col = rows_col.child(
            h_flex()
                .w_full()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(120.))
                        .flex_shrink_0()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(slot_label),
                )
                .child(
                    Button::new(SharedString::from(format!(
                        "global-stage-provider-{}",
                        slot.as_tag()
                    )))
                    .secondary()
                    .with_size(Size::XSmall)
                    .label(format!("{provider_label} ▾"))
                    .dropdown_menu(move |mut menu, _, _| {
                        let w0 = weak_prov.clone();
                        menu = menu.item(
                            PopupMenuItem::new(format!("跟随首选 Agent ({preferred_for_menu})"))
                                .checked(cur_pid.is_none())
                                .on_click(move |_, window, cx| {
                                    if let Some(ent) = w0.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.update_global_stage_slot_provider(
                                                slot, None, window, cx,
                                            );
                                        });
                                    }
                                }),
                        );
                        for p in &providers_for_menu {
                            let pid = p.id.clone();
                            let pname = p.name.clone();
                            let checked = cur_pid.as_deref() == Some(pid.as_str());
                            let w_item = weak_prov.clone();
                            menu = menu.item(
                                PopupMenuItem::new(pname).checked(checked).on_click(
                                    move |_, window, cx| {
                                        if let Some(ent) = w_item.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.update_global_stage_slot_provider(
                                                    slot,
                                                    Some(pid.clone()),
                                                    window,
                                                    cx,
                                                );
                                            });
                                        }
                                    },
                                ),
                            );
                        }
                        menu
                    }),
                )
                .child(model_cell)
                .child(
                    Button::new(SharedString::from(format!(
                        "global-stage-policy-{}",
                        slot.as_tag()
                    )))
                    .secondary()
                    .with_size(Size::XSmall)
                    .label(policy_label)
                    .tooltip(policy_tooltip)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_global_stage_slot_policy(slot, cx);
                    })),
                ),
        );
    }

    v_flex()
        .w_full()
        .p_3()
        .gap_2()
        .rounded_lg()
        .bg(theme.secondary.opacity(0.45))
        .border_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .child(Icon::new(LucideIcon::Layers).size_3p5())
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("阶段默认协同策略"),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("按阶段分别配置默认 CLI、模型与会话策略（实时落盘）"),
                ),
        )
        .child(rows_col)
        .into_any_element()
}

fn render_openspec_engine_card(
    app: &ArbiterApp,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let status = app.openspec_cli_status.clone().unwrap_or_default();
    let cfg = &app.openspec_cli_config;
    let busy = app.cli_task_busy.is_some();
    let installed = status.installed;
    let status_color = if installed {
        ui_tokens::semantic_success(theme)
    } else {
        ui_tokens::semantic_warning(theme)
    };
    let ver_label = status
        .current_version
        .as_deref()
        .map(|v| format!("v{v}"))
        .unwrap_or_else(|| "未安装".to_string());
    let latest_label = status
        .latest_version
        .as_deref()
        .map(|v| format!("最新 v{v}"))
        .unwrap_or_default();
    let node_hint = match (&status.node_version, &status.pkg_manager) {
        (Some(nv), Some(mgr)) => {
            let mgr_name = std::path::Path::new(mgr)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("npm");
            format!("Node {nv} · {mgr_name}")
        }
        _ => "未检测到 Node/npm（可点设置配自定义命令）".to_string(),
    };
    let cmd_preview = if installed {
        resolve_openspec_upgrade_cmd(cfg, &status).ok()
    } else {
        resolve_openspec_install_cmd(cfg, &status).ok()
    };

    let mut box_view = v_flex()
        .p_3()
        .gap_2()
        .rounded_lg()
        .bg(ui_tokens::card_surface_bg(theme))
        .border_1()
        .border_color(if status.update_available {
            ui_tokens::semantic_success(theme).opacity(0.45)
        } else {
            theme.border
        })
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.))
                        .child(
                            div()
                                .w(px(28.))
                                .h(px(28.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_md()
                                .bg(status_color.opacity(0.14))
                                .border_1()
                                .border_color(status_color.opacity(0.3))
                                .child(
                                    Icon::new(LucideIcon::BookOpen)
                                        .size(px(14.))
                                        .text_color(status_color),
                                ),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w(px(0.))
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .gap_1p5()
                                        .items_center()
                                        .flex_wrap()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.foreground)
                                                .child("核心协同引擎 · OpenSpec CLI"),
                                        )
                                        .child(
                                            div()
                                                .px_1p5()
                                                .rounded(px(4.))
                                                .bg(status_color.opacity(0.14))
                                                .font_family("Menlo")
                                                .text_xs()
                                                .text_color(status_color)
                                                .child(ver_label),
                                        )
                                        .when(!latest_label.is_empty(), |el| {
                                            el.child(
                                                div()
                                                    .px_1p5()
                                                    .rounded(px(4.))
                                                    .bg(theme.primary.opacity(0.12))
                                                    .font_family("Menlo")
                                                    .text_xs()
                                                    .text_color(theme.primary)
                                                    .child(latest_label),
                                            )
                                        })
                                        .when(installed && status.install_source != "unknown", |el| {
                                            el.child(
                                                div()
                                                    .px_1()
                                                    .rounded(px(4.))
                                                    .bg(theme.secondary)
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(format!("来源: {}", status.install_source)),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .truncate()
                                        .child(if let Some(p) = &status.bin_path {
                                            format!("{node_hint} · {}", p.display())
                                        } else {
                                            node_hint
                                        }),
                                ),
                        ),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1()
                        .items_center()
                        .child(
                            Button::new("openspec-cli-check")
                                .ghost()
                                .with_size(Size::XSmall)
                                .disabled(app.openspec_cli_checking || busy)
                                .icon(LucideIcon::RefreshCw)
                                .label(if app.openspec_cli_checking { "检测中" } else { "检测版本" })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.refresh_openspec_cli_status(true, cx);
                                })),
                        )
                        .when(!installed, |el| {
                            el.child(
                                Button::new("openspec-cli-install")
                                    .primary()
                                    .with_size(Size::XSmall)
                                    .disabled(busy)
                                    .icon(LucideIcon::Download)
                                    .label("一键安装")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_openspec_cli_action("install", cx);
                                    })),
                            )
                        })
                        .when(installed, |el| {
                            el.child(
                                Button::new("openspec-cli-upgrade")
                                    .with_size(Size::XSmall)
                                    .disabled(busy)
                                    .when(status.update_available, |b| b.primary())
                                    .when(!status.update_available, |b| b.secondary())
                                    .icon(LucideIcon::CircleArrowUp)
                                    .label(if status.update_available { "立即升级" } else { "升级" })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_openspec_cli_action("upgrade", cx);
                                    })),
                            )
                            .child(
                                Button::new("openspec-cli-uninstall")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .disabled(busy || resolve_openspec_uninstall_cmd(cfg, &status).is_err())
                                    .icon(LucideIcon::Trash)
                                    .label("卸载")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_openspec_cli_action("uninstall", cx);
                                    })),
                            )
                        })
                        .child(
                            Button::new("openspec-cli-custom-toggle")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Settings)
                                .label("设置")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.openspec_cli_show_custom = !this.openspec_cli_show_custom;
                                    cx.notify();
                                })),
                        ),
                ),
        );

    if app.openspec_cli_show_custom {
        box_view = box_view.child(
            v_flex()
                .pt_2()
                .gap_1p5()
                .border_t_1()
                .border_color(theme.border)
                .when_some(cmd_preview, |el, cmd| {
                    el.child(
                        div()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(format!("当前执行命令: {cmd}")),
                    )
                })
                .child(Input::new(&app.openspec_registry_input).small())
                .child(Input::new(&app.openspec_install_cmd_input).small())
                .child(Input::new(&app.openspec_upgrade_cmd_input).small())
                .child(Input::new(&app.openspec_uninstall_cmd_input).small())
                .child(
                    h_flex()
                        .justify_end()
                        .child(
                            Button::new("openspec-cli-save-cfg")
                                .secondary()
                                .with_size(Size::XSmall)
                                .label("保存命令配置")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save_openspec_cli_config_from_ui(cx);
                                })),
                        ),
                ),
        );
    }

    box_view.into_any_element()
}

/// 项目级协同与规范配置弹窗（SpecHub 需求总仓 + 分支命名模板 + 提交模板）
fn render_project_spec_settings_modal(
    app: &mut ArbiterApp,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let (w, h) = app.box_size("project-spec-settings", 640.0, 560.0);
    let pid = app.spec_settings_project_id;
    let proj = pid.and_then(|id| app.projects().into_iter().find(|p| p.id == id));
    let app_weak = cx.weak_entity();

    let proj_root = proj.as_ref().map(|p| p.root_path.clone());
    let repos_list = proj
        .as_ref()
        .map(|p| p.discovered_repos.clone())
        .unwrap_or_default();
    let proj_name = proj
        .as_ref()
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "当前项目".to_string());

    let cur_hub_raw = app.spec_settings_hub_path_input.read(cx).value().trim().to_string();
    let has_hub = !cur_hub_raw.is_empty();
    let hub_path_norm = has_hub.then(|| normalize_user_path(&cur_hub_raw));
    let matched_repo = hub_path_norm
        .as_ref()
        .and_then(|hp| repos_list.iter().find(|r| r.abs_path == *hp));
    let hub_is_git =
        matched_repo.is_some() || hub_path_norm.as_ref().is_some_and(|p| p.join(".git").exists());
    let effective_branch_pr =
        has_hub && hub_is_git && app.spec_settings_hub_mode == SpecHubMode::BranchPr;
    let cur_hub_label = if let Some(r) = matched_repo {
        r.name.clone()
    } else if !cur_hub_raw.is_empty() {
        cur_hub_raw.clone()
    } else {
        "无（各仓独立管理）".to_string()
    };

    let hub_tpl_val = app
        .spec_settings_hub_branch_tpl_input
        .read(cx)
        .value()
        .trim()
        .to_string();
    let code_tpl_val = app
        .spec_settings_code_branch_tpl_input
        .read(cx)
        .value()
        .trim()
        .to_string();
    let commit_tpl_val = app
        .spec_settings_commit_tpl_input
        .read(cx)
        .value()
        .trim()
        .to_string();
    let preview_cfg = BranchNamingConfig {
        spec_hub_template: if hub_tpl_val.is_empty() {
            "{slug}".to_string()
        } else {
            hub_tpl_val
        },
        code_repo_template: if code_tpl_val.is_empty() {
            "{slug}".to_string()
        } else {
            code_tpl_val
        },
        repo_overrides: Default::default(),
    };
    let preview_hub_branch =
        preview_cfg.resolve_branch_name("auth-v2", Some("1024"), "spec-hub", true);
    let preview_code_branch =
        preview_cfg.resolve_branch_name("auth-v2", Some("1024"), "service-a", false);
    let requires_change_id = preview_cfg.code_repo_template.contains("{change_id}")
        || (effective_branch_pr && preview_cfg.spec_hub_template.contains("{change_id}"));
    let commit_preview = if commit_tpl_val.is_empty() {
        "默认预览: feat(service-a): complete auth-v2（有单号时为 feat(service-a): #1024 auth-v2）"
            .to_string()
    } else {
        format!(
            "预览: {}",
            commit_tpl_val
                .replace("{slug}", "auth-v2")
                .replace("{change_id}", "1024")
                .replace("{repo}", "service-a")
        )
    };
    let warn_color = ui_tokens::semantic_warning(&theme);

    v_flex()
        .id("modal-project-spec-settings")
        .relative()
        .occlude()
        .overflow_hidden()
        .w(px(w))
        .min_h(px(h))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(format!("协同与规范设置 · {proj_name}")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("配置新建工作区与交付提交的默认规则（全部可选，不配则各仓独立按需求名拉分支）"),
                        ),
                )
                .child(
                    Button::new("modal-spec-cfg-close")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_project_spec_settings = false;
                            cx.notify();
                        })),
                ),
        )
        .child(
            v_flex()
                .gap_1p5()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child("需求总仓（可选 · 跨仓集中存 proposal.md）"),
                        )
                        .child(
                            Button::new("modal-spec-hub-picker")
                                .secondary()
                                .with_size(Size::XSmall)
                                .label(format!("{cur_hub_label} ▾"))
                                .dropdown_menu(move |mut menu, _, _| {
                                    let w0 = app_weak.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new("无（各仓独立，推荐单仓项目）").on_click(
                                            move |_, window, cx| {
                                                if let Some(ent) = w0.upgrade() {
                                                    ent.update(cx, |this, cx| {
                                                        this.spec_settings_hub_repo_name = None;
                                                        this.spec_settings_hub_path_input.update(
                                                            cx,
                                                            |i, cx| i.set_value("", window, cx),
                                                        );
                                                        cx.notify();
                                                    });
                                                }
                                            },
                                        ),
                                    );
                                    if let Some(root_p) = proj_root.clone() {
                                        let w_root = app_weak.clone();
                                        let root_tag = if dir_has_openspec(&root_p) {
                                            "根项目目录 [含 openspec]"
                                        } else {
                                            "根项目目录"
                                        };
                                        menu = menu.item(PopupMenuItem::new(root_tag).on_click(
                                            move |_, window, cx| {
                                                if let Some(ent) = w_root.upgrade() {
                                                    let p_str = root_p.display().to_string();
                                                    let is_git_root = root_p.join(".git").exists();
                                                    ent.update(cx, |this, cx| {
                                                        this.spec_settings_hub_repo_name = None;
                                                        if !is_git_root {
                                                            this.spec_settings_hub_mode =
                                                                SpecHubMode::MainDirect;
                                                        }
                                                        this.spec_settings_hub_path_input.update(
                                                            cx,
                                                            |i, cx| i.set_value(&p_str, window, cx),
                                                        );
                                                        cx.notify();
                                                    });
                                                }
                                            },
                                        ));
                                    }
                                    if !repos_list.is_empty() {
                                        menu = menu.separator();
                                    }
                                    for r in &repos_list {
                                        let rname = r.name.clone();
                                        let rpath = r.abs_path.display().to_string();
                                        let lbl = if dir_has_openspec(&r.abs_path) {
                                            format!("{rname} [含 openspec]")
                                        } else {
                                            rname.clone()
                                        };
                                        let w_r = app_weak.clone();
                                        menu = menu.item(PopupMenuItem::new(lbl).on_click(
                                            move |_, window, cx| {
                                                if let Some(ent) = w_r.upgrade() {
                                                    ent.update(cx, |this, cx| {
                                                        this.spec_settings_hub_repo_name =
                                                            Some(rname.clone());
                                                        this.spec_settings_hub_path_input.update(
                                                            cx,
                                                            |i, cx| i.set_value(&rpath, window, cx),
                                                        );
                                                        cx.notify();
                                                    });
                                                }
                                            },
                                        ));
                                    }
                                    menu
                                }),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("仅集中存放总需求提案 proposal.md，也是新建需求的默认路径；各仓设计/任务仍留在各自业务仓。单仓开发建议选“无”。"),
                )
                .child(Input::new(&app.spec_settings_hub_path_input).small()),
        )
        .child({
            let modal_tokens = ui_tokens::UiTokens::from_theme(&theme);
            let preview_base = hub_path_norm
                .clone()
                .or_else(|| proj.as_ref().map(|p| p.root_path.clone()));
            let mut info_box = v_flex()
                .p_2p5()
                .gap_1p5()
                .rounded_md()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border);
            if let Some(base) = preview_base {
                let double_nested = base.file_name().and_then(|s| s.to_str()) == Some("openspec")
                    && (base.join("openspec").join("changes").is_dir()
                        || base.join("changes").is_dir());
                let effective_root = if double_nested {
                    base.parent()
                        .map(|p| p.to_path_buf())
                        .unwrap_or_else(|| base.clone())
                } else {
                    base.clone()
                };
                let changes_dir = effective_root.join("openspec").join("changes");
                let is_init = dir_has_openspec(&effective_root) || changes_dir.is_dir();
                let active_count = std::fs::read_dir(&changes_dir)
                    .ok()
                    .map(|rd| {
                        rd.flatten()
                            .filter(|e| {
                                let name = e.file_name().to_string_lossy().to_string();
                                e.path().is_dir() && name != "archive" && !name.starts_with('.')
                            })
                            .count()
                    })
                    .unwrap_or(0);
                let fix_path_str = effective_root.display().to_string();
                let init_target = effective_root.clone();

                info_box = info_box
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(format!("生效路径: {}", changes_dir.display())),
                            )
                            .child(ui_tokens::status_pill(
                                if is_init {
                                    format!("已初始化 · {active_count} 个活跃变更")
                                } else {
                                    "未初始化".to_string()
                                },
                                if is_init {
                                    &modal_tokens.success
                                } else {
                                    &modal_tokens.warning
                                },
                            )),
                    )
                    .when(double_nested, |el2| {
                        el2.child(
                            h_flex()
                                .px_2()
                                .py_1()
                                .gap_2()
                                .items_center()
                                .justify_between()
                                .rounded_sm()
                                .bg(ui_tokens::banner_warning_bg(&theme))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .text_xs()
                                        .text_color(warn_color)
                                        .child("检测到路径末尾包含 `openspec/`，继续使用可能导致双重 openspec 嵌套。"),
                                )
                                .child(
                                    Button::new("spec-settings-fix-nesting")
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .label("修正为父目录")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.spec_settings_hub_path_input.update(cx, |i, cx| {
                                                i.set_value(&fix_path_str, window, cx);
                                            });
                                            cx.notify();
                                        })),
                                ),
                        )
                    })
                    .when(!is_init && !double_nested, |el2| {
                        el2.child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("目标路径尚未存在 openspec/changes 目录"),
                                )
                                .child(
                                    Button::new("spec-settings-quick-init")
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::FolderPlus)
                                        .label("一键初始化 OpenSpec")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.init_openspec_at_path(&init_target, cx);
                                        })),
                                ),
                        )
                    });
            }
            info_box
        })
        .when(has_hub, |el| {
            el.child(
                v_flex()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("总仓协同模式:"),
                            )
                            .child(
                                Button::new("spec-hub-mode-branch")
                                    .with_size(Size::XSmall)
                                    .disabled(!hub_is_git)
                                    .when(effective_branch_pr, |b| b.primary())
                                    .when(!effective_branch_pr, |b| b.secondary())
                                    .label("拉分支提 PR（挂载进 Worktree）")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.spec_settings_hub_mode = SpecHubMode::BranchPr;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("spec-hub-mode-main")
                                    .with_size(Size::XSmall)
                                    .when(!effective_branch_pr, |b| b.primary())
                                    .when(effective_branch_pr, |b| b.secondary())
                                    .label("直连主干目录")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.spec_settings_hub_mode = SpecHubMode::MainDirect;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when(!hub_is_git, |el| {
                        el.child(
                            div()
                                .px_2p5()
                                .py_1p5()
                                .rounded_md()
                                .bg(ui_tokens::banner_warning_bg(&theme))
                                .text_xs()
                                .text_color(warn_color)
                                .child("当前目录不是 Git 仓库（无 .git），仅支持「直连主干目录」直接读写 proposal.md，不会拉分支或建 Worktree。"),
                        )
                    })
                    .when(hub_is_git, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(if effective_branch_pr {
                                    "新建需求工作区时，将总仓一并挂入 Worktree 并按下方模板切分支，文档走 PR 合并。"
                                } else {
                                    "不给总仓切分支或建 Worktree，直接在总仓主干目录读写 proposal.md。"
                                }),
                        )
                    }),
            )
        })
        .child(
            v_flex()
                .p_2p5()
                .gap_2()
                .rounded_md()
                .bg(ui_tokens::card_surface_bg(&theme))
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("新建工作区时的 Git 分支名规则"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("可用变量：{slug} 需求英文标识 · {change_id} 需求单号 · {repo} 仓库名"),
                )
                .when(effective_branch_pr, |el| {
                    el.child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("需求总仓分支模板:"),
                            )
                            .child(Input::new(&app.spec_settings_hub_branch_tpl_input).small()),
                    )
                })
                .child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("业务代码仓分支模板:"),
                        )
                        .child(Input::new(&app.spec_settings_code_branch_tpl_input).small()),
                )
                .child(
                    div()
                        .w_full()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if effective_branch_pr {
                            format!(
                                "预览 (slug=auth-v2, change_id=1024, repo=service-a): 总仓={preview_hub_branch} | 业务仓={preview_code_branch}"
                            )
                        } else {
                            format!(
                                "预览 (slug=auth-v2, change_id=1024, repo=service-a): 业务仓分支={preview_code_branch}"
                            )
                        }),
                )
                .when(requires_change_id, |el| {
                    el.child(
                        div()
                            .px_2p5()
                            .py_1p5()
                            .rounded_md()
                            .bg(ui_tokens::banner_warning_bg(&theme))
                            .text_xs()
                            .text_color(warn_color)
                            .child("已包含 {change_id}：新建绑定 OpenSpec 的工作区时将强制要求填写需求单号。"),
                    )
                }),
        )
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child("交付提交信息首行模板（可选）"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("交付面板自动生成 Git commit 时的首行格式（支持 {slug} / {change_id} / {repo}），留空使用默认格式。"),
                )
                .child(Input::new(&app.spec_settings_commit_tpl_input).small())
                .child(
                    div()
                        .w_full()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(commit_preview),
                ),
        )
        .child(
            h_flex()
                .mt_auto()
                .gap_2()
                .justify_end()
                .child(
                    Button::new("modal-spec-cfg-cancel")
                        .ghost()
                        .with_size(Size::Small)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_project_spec_settings = false;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("modal-spec-cfg-save")
                        .primary()
                        .with_size(Size::Small)
                        .label("保存配置")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.save_project_spec_settings(cx);
                        })),
                ),
        )
        .child(render_box_resize_grip(
            "project-spec-settings",
            (640.0, 560.0),
            (500.0, 440.0),
            &theme,
            cx,
        ))
        .into_any_element()
}

/// 独立紧凑 CLI 新增/编辑小窗（补全全部中文标签与原生安装/升级命令字段）
fn render_cli_edit_submodal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let (w, h) = app.box_size("cli-edit", 580.0, 520.0);
    let form_title = match &app.cli_editing_id {
        Some(id) => format!("编辑 CLI 配置: {id}"),
        None => "添加自定义 CLI 工具".to_string(),
    };

    let labeled_field = |label: &'static str, input_el: AnyElement| {
        v_flex()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .child(label),
            )
            .child(input_el)
    };

    v_flex()
        .id("modal-cli-edit-card")
        .relative()
        .occlude()
        .w(px(w))
        .min_h(px(h))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(form_title),
                )
                .child(
                    Button::new("modal-cli-edit-close")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_cli_edit_modal = false;
                            cx.notify();
                        })),
                ),
        )
        .child(
            v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().child(labeled_field(
                            "工具 ID",
                            Input::new(&app.cli_id_input).small().into_any_element(),
                        )))
                        .child(div().flex_1().child(labeled_field(
                            "显示名称",
                            Input::new(&app.cli_name_input).small().into_any_element(),
                        ))),
                )
                .child(labeled_field(
                    "可执行文件 / 命令名",
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(div().flex_1().child(Input::new(&app.cli_bin_input).small()))
                        .child(
                            Button::new("modal-cli-browse-bin")
                                .secondary()
                                .with_size(Size::Small)
                                .label("浏览...")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.browse_cli_executable(cx);
                                })),
                        )
                        .into_any_element(),
                ))
                .child(labeled_field(
                    "默认启动参数（空格分隔）",
                    Input::new(&app.cli_args_input).small().into_any_element(),
                ))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div().flex_1().child(labeled_field(
                                "必需环境变量（逗号分隔）",
                                Input::new(&app.cli_req_env_input)
                                    .small()
                                    .into_any_element(),
                            )),
                        )
                        .child(
                            div().flex_1().child(labeled_field(
                                "注入环境变量（KEY=VALUE）",
                                Input::new(&app.cli_env_pairs_input)
                                    .small()
                                    .into_any_element(),
                            )),
                        ),
                )
                .child(labeled_field(
                    "原生安装命令（可选）",
                    Input::new(&app.cli_install_cmd_input)
                        .small()
                        .into_any_element(),
                ))
                .child(labeled_field(
                    "原生升级命令（可选）",
                    Input::new(&app.cli_upgrade_cmd_input)
                        .small()
                        .into_any_element(),
                ))
                .child(labeled_field(
                    "原生卸载命令（可选）",
                    Input::new(&app.cli_uninstall_cmd_input)
                        .small()
                        .into_any_element(),
                )),
        )
        .child(
            h_flex()
                .mt_auto()
                .gap_2()
                .justify_end()
                .child(
                    Button::new("modal-cli-edit-cancel")
                        .ghost()
                        .with_size(Size::Small)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_cli_edit_modal = false;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("modal-cli-reset")
                        .secondary()
                        .with_size(Size::Small)
                        .label("清空重置")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.reset_cli_form(window, cx);
                        })),
                )
                .child(
                    Button::new("modal-cli-save")
                        .primary()
                        .with_size(Size::Small)
                        .label("保存 CLI 配置")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.save_cli_provider_from_form(window, cx);
                        })),
                ),
        )
        .child(render_box_resize_grip(
            "cli-edit",
            (580.0, 520.0),
            (460.0, 420.0),
            &theme,
            cx,
        ))
        .into_any_element()
}

fn render_batch_merge_summary_rows(
    id_prefix: &str,
    results: &[(String, BatchMergeOutcomeStatus)],
    theme: &Theme,
    tokens: &ui_tokens::UiTokens,
) -> Stateful<Div> {
    let mut list = v_flex()
        .id(SharedString::from(format!("{id_prefix}-list")))
        .w_full()
        .max_h(px(200.))
        .overflow_y_scroll()
        .gap_1();
    for (idx, (repo_name, status)) in results.iter().enumerate() {
        let (badge_label, tone, detail) = match status {
            BatchMergeOutcomeStatus::Merged(msg) => ("成功", &tokens.success, msg.clone()),
            BatchMergeOutcomeStatus::Skipped(msg) => ("跳过", &tokens.info, msg.clone()),
            BatchMergeOutcomeStatus::Aborted(msg) => ("中止", &tokens.warning, msg.clone()),
            BatchMergeOutcomeStatus::Failed(msg) => ("失败", &tokens.danger, msg.clone()),
        };
        list = list.child(
            h_flex()
                .id(SharedString::from(format!("{id_prefix}-row-{idx}")))
                .px_2p5()
                .py_1p5()
                .gap_2()
                .items_center()
                .rounded_sm()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .child(ui_tokens::status_pill(badge_label, tone))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(repo_name.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(detail),
                ),
        );
    }
    list
}

fn render_batch_merge_summary_modal(
    results: &[(String, BatchMergeOutcomeStatus)],
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let mut merged = 0usize;
    let mut skipped = 0usize;
    let mut aborted = 0usize;
    let mut failed = 0usize;
    for (_, st) in results {
        match st {
            BatchMergeOutcomeStatus::Merged(_) => merged += 1,
            BatchMergeOutcomeStatus::Skipped(_) => skipped += 1,
            BatchMergeOutcomeStatus::Aborted(_) => aborted += 1,
            BatchMergeOutcomeStatus::Failed(_) => failed += 1,
        }
    }

    v_flex()
        .id("modal-batch-merge-summary-card")
        .relative()
        .occlude()
        .w(px(620.))
        .max_w(px(760.))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::GitMerge)
                                .size(px(16.))
                                .text_color(if failed > 0 {
                                    tokens.danger.fg
                                } else {
                                    tokens.success.fg
                                }),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("多仓批量分支合并结果汇总"),
                        ),
                )
                .child(
                    Button::new("modal-batch-summary-close-x")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.batch_merge_summary = None;
                            cx.notify();
                        })),
                ),
        )
        .child(
            h_flex()
                .gap_1p5()
                .flex_wrap()
                .child(ui_tokens::status_pill(
                    format!("成功 {merged}"),
                    &tokens.success,
                ))
                .when(skipped > 0, |el| {
                    el.child(ui_tokens::status_pill(
                        format!("跳过 {skipped}"),
                        &tokens.info,
                    ))
                })
                .when(aborted > 0, |el| {
                    el.child(ui_tokens::status_pill(
                        format!("中止 {aborted}"),
                        &tokens.warning,
                    ))
                })
                .when(failed > 0, |el| {
                    el.child(ui_tokens::status_pill(
                        format!("失败 {failed}"),
                        &tokens.danger,
                    ))
                }),
        )
        .child(render_batch_merge_summary_rows(
            "modal-batch-summary-standalone",
            results,
            &theme,
            &tokens,
        ))
        .child(
            h_flex()
                .justify_end()
                .items_center()
                .gap_2()
                .child(
                    Button::new("modal-batch-summary-reopen-git")
                        .secondary()
                        .with_size(Size::Small)
                        .icon(LucideIcon::GitBranch)
                        .label("返回分支管理")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_git_ops_modal(None, cx);
                        })),
                )
                .child(
                    Button::new("modal-batch-summary-close")
                        .primary()
                        .with_size(Size::Small)
                        .label("完成")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.batch_merge_summary = None;
                            cx.notify();
                        })),
                ),
        )
        .into_any_element()
}

/// 手动双向多仓批量分支合并弹窗（支持拉入当前 & 单向合入目标并推送，支持模式 A 统一远端分支联动 & 模式 B 逐仓配置合并）
fn render_git_ops_modal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let (w, h) = app.box_size("git-ops", 880.0, 650.0);

    let statuses = app.repo_git_statuses.clone();
    let repo_targets: Vec<(String, String)> = if let (Some(proj), Some(ws)) =
        (app.active_project(), app.active_workspace())
    {
        resolve_workspace_repo_targets(&proj, &ws)
            .into_iter()
            .map(|t| (t.repo_name, t.base_branch))
            .collect()
    } else {
        Vec::new()
    };
    let repo_items: Vec<(String, Option<String>, Option<(usize, usize)>)> =
        if !repo_targets.is_empty() {
            repo_targets
                .into_iter()
                .map(|(name, base_branch)| {
                    if let Some(st) = statuses.iter().find(|s| s.repo_name == name) {
                        (name, Some(st.branch.clone()), Some((st.ahead, st.behind)))
                    } else {
                        let branch_hint = (!base_branch.is_empty()).then_some(base_branch);
                        (name, branch_hint, None)
                    }
                })
                .collect()
        } else {
            statuses
                .iter()
                .map(|st| {
                    (
                        st.repo_name.clone(),
                        Some(st.branch.clone()),
                        Some((st.ahead, st.behind)),
                    )
                })
                .collect()
        };

    let selected_repo = app
        .git_ops_repo_name
        .clone()
        .filter(|n| repo_items.iter().any(|(rn, _, _)| rn == n))
        .or_else(|| repo_items.first().map(|(rn, _, _)| rn.clone()));
    let selected_status_ab = selected_repo
        .as_deref()
        .and_then(|rn| statuses.iter().find(|s| s.repo_name == rn))
        .map(|s| (s.ahead, s.behind));
    let selected_fallback_branch = selected_repo
        .as_deref()
        .and_then(|rn| repo_items.iter().find(|(n, _, _)| n == rn))
        .and_then(|(_, b, _)| b.clone());

    let catalog = selected_repo
        .as_deref()
        .and_then(|rn| app.git_ops_catalogs.get(rn).cloned())
        .or_else(|| app.git_ops_branch_catalog.clone());
    let cur_branch_label = catalog
        .as_ref()
        .map(|c| c.current_branch.clone())
        .or(selected_fallback_branch)
        .unwrap_or_else(|| "HEAD".to_string());

    let is_push = app.git_ops_direction == MergeDirection::PushToTarget;
    let is_unified_mode = app.git_ops_batch_mode == GitOpsBatchMode::UnifiedRemote;
    let unified_rb_opt = app
        .git_ops_unified_remote_branch
        .clone()
        .filter(|s| !s.trim().is_empty());

    let mut repos_col = v_flex()
        .id("modal-git-repos-col")
        .size_full()
        .overflow_y_scroll()
        .p_2()
        .gap_1();
    if repo_items.is_empty() {
        repos_col = repos_col.child(
            div()
                .p_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("暂无仓库"),
        );
    }
    let busy_ops = app.busy_merge_ops || app.git_ops_deleting_branch;
    for (rname, branch_opt, ab_opt) in &repo_items {
        let active = selected_repo.as_deref() == Some(rname.as_str());
        let rname_click = rname.clone();
        let rname_toggle = rname.clone();
        let repo_cat = app
            .git_ops_catalogs
            .get(rname)
            .or_else(|| active.then_some(catalog.as_ref()).flatten());
        let branch_disp = repo_cat
            .map(|c| c.current_branch.clone())
            .or_else(|| branch_opt.clone())
            .unwrap_or_else(|| "-".to_string());
        let is_dirty = app.git_ops_dirty_repos.get(rname).copied().unwrap_or(false);
        let is_loading = app.git_ops_loading_repos.contains(rname);
        let plan = app.git_ops_repo_plans.get(rname).cloned().unwrap_or_default();
        let plan_branch = plan
            .branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .map(str::to_string);

        let mut row = v_flex()
            .id(SharedString::from(format!("modal-git-repo-{rname}")))
            .flex_shrink_0()
            .px_2()
            .py_1p5()
            .gap_0p5()
            .rounded_sm()
            .cursor_pointer()
            .border_1()
            .border_color(if active {
                theme.primary.opacity(0.45)
            } else {
                theme.transparent
            })
            .bg(if active {
                theme.primary.opacity(0.12)
            } else {
                theme.transparent
            })
            .hover(|s| s.bg(theme.accent.opacity(0.45)))
            .on_click(cx.listener(move |this, _, _, cx| {
                if busy_ops {
                    return;
                }
                this.select_git_ops_repo(rname_click.clone(), cx);
            }))
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .when(!is_unified_mode, |el| {
                        el.child(
                            div()
                                .id(SharedString::from(format!("modal-git-repo-chk-{rname}")))
                                .flex_shrink_0()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if !this.busy_merge_ops {
                                        this.toggle_git_ops_repo_enabled(rname_toggle.clone(), cx);
                                    }
                                }))
                                .child(render_modern_checkbox(plan.enabled, &theme)),
                        )
                    })
                    .child(
                        Icon::new(LucideIcon::FolderGit2)
                            .size(px(12.))
                            .text_color(if active {
                                theme.primary
                            } else {
                                theme.muted_foreground
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if active {
                                theme.primary
                            } else {
                                theme.foreground
                            })
                            .truncate()
                            .child(rname.clone()),
                    )
                    .when(is_dirty, |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .px_1()
                                .py(px(0.5))
                                .rounded(px(3.))
                                .bg(tokens.warning.bg)
                                .border_1()
                                .border_color(tokens.warning.border)
                                .text_xs()
                                .text_color(tokens.warning.fg)
                                .child("脏"),
                        )
                    }),
            )
            .child(
                h_flex()
                    .pl(px(if is_unified_mode { 16. } else { 20. }))
                    .gap_1()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(branch_disp),
                    )
                    .when_some(*ab_opt, |el, (ahead, behind)| {
                        el.when(ahead > 0 || behind > 0, |el2| {
                            el2.child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("↑{ahead} ↓{behind}")),
                            )
                        })
                    }),
            );

        if is_unified_mode {
            let status_el = if is_loading && repo_cat.is_none() {
                div()
                    .pl(px(16.))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("正在加载分支...")
                    .into_any_element()
            } else if let Some(ref urb) = unified_rb_opt {
                if plan.enabled && plan_branch.is_some() {
                    h_flex()
                        .pl(px(16.))
                        .gap_1()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::Check)
                                .size(px(11.))
                                .text_color(tokens.success.fg),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(tokens.success.fg)
                                .truncate()
                                .child(if is_push {
                                    format!("→ {urb}")
                                } else {
                                    format!("← {urb}")
                                }),
                        )
                        .into_any_element()
                } else {
                    div()
                        .pl(px(16.))
                        .child(ui_tokens::status_pill("无此分支（自动跳过）", &tokens.warning))
                        .into_any_element()
                }
            } else {
                div()
                    .pl(px(16.))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("待选统一远端分支")
                    .into_any_element()
            };
            row = row.child(status_el);
        } else {
            let plan_text = if let Some(b) = plan_branch {
                let target_disp = match (is_push, plan.remote.as_deref()) {
                    (_, Some(rem)) if !rem.trim().is_empty() => format!("{rem}/{b}"),
                    (true, _) => format!("origin/{b}"),
                    (false, _) => b,
                };
                let prefix = if is_push { "→ " } else { "← " };
                let color = if plan.enabled {
                    theme.primary
                } else {
                    theme.muted_foreground
                };
                div()
                    .pl(px(20.))
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(color)
                    .truncate()
                    .child(format!("{prefix}{target_disp}"))
            } else {
                div()
                    .pl(px(20.))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("未选目标分支")
            };
            row = row.child(plan_text);
        }

        repos_col = repos_col.child(row);
    }

    let default_remote = catalog
        .as_ref()
        .and_then(|c| {
            c.remotes
                .iter()
                .find(|r| r.as_str() == "origin")
                .or_else(|| c.remotes.first())
                .cloned()
        })
        .unwrap_or_else(|| "origin".to_string());

    let dirty_repos = app.batch_merge_dirty_repos();
    let any_loading_repos = !app.git_ops_loading_repos.is_empty() || app.git_ops_loading_branches;
    let all_repo_names: Vec<String> = repo_items.iter().map(|(rn, _, _)| rn.clone()).collect();

    let mut right_panel = v_flex()
        .size_full()
        .overflow_hidden()
        .p_3()
        .gap_2();

    // 顶部方向与模式切换区
    right_panel = right_panel.child(
        v_flex()
            .flex_shrink_0()
            .gap_1p5()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        ui_tokens::segmented_bar(&theme)
                            .child(
                                ui_tokens::segmented_item_with_icon(
                                    "modal-git-mode-unified",
                                    LucideIcon::Globe,
                                    "模式 A · 统一远端分支全仓联动",
                                    is_unified_mode,
                                    &theme,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if this.busy_merge_ops || this.git_ops_deleting_branch {
                                        return;
                                    }
                                    this.set_git_ops_batch_mode(GitOpsBatchMode::UnifiedRemote, cx);
                                })),
                            )
                            .child(
                                ui_tokens::segmented_item_with_icon(
                                    "modal-git-mode-per-repo",
                                    LucideIcon::Layers,
                                    "模式 B · 逐仓配置合并",
                                    !is_unified_mode,
                                    &theme,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if this.busy_merge_ops || this.git_ops_deleting_branch {
                                        return;
                                    }
                                    this.set_git_ops_batch_mode(GitOpsBatchMode::PerRepo, cx);
                                })),
                            ),
                    )
                    .child(
                        Button::new("modal-git-refresh-all-branches")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::RefreshCw)
                            .label(if any_loading_repos {
                                "加载中..."
                            } else {
                                "刷新全部分支"
                            })
                            .disabled(any_loading_repos || busy_ops)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                for rn in &all_repo_names {
                                    this.load_git_ops_branches(rn, cx);
                                }
                            })),
                    ),
            )
            .child(
                ui_tokens::segmented_bar(&theme)
                    .child(
                        ui_tokens::segmented_item_with_icon(
                            "modal-git-dir-pull",
                            LucideIcon::ArrowDownToLine,
                            "拉入当前分支（所选分支 → 当前分支）",
                            !is_push,
                            &theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.busy_merge_ops {
                                return;
                            }
                            this.set_git_ops_direction(MergeDirection::PullIntoCurrent, cx);
                        })),
                    )
                    .child(
                        ui_tokens::segmented_item_with_icon(
                            "modal-git-dir-push",
                            LucideIcon::ArrowUpFromLine,
                            "合入目标分支并推送（当前分支 → 所选目标分支）",
                            is_push,
                            &theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.busy_merge_ops {
                                return;
                            }
                            this.set_git_ops_direction(MergeDirection::PushToTarget, cx);
                        })),
                    ),
            )
            .when(is_push, |el| {
                el.child(
                    h_flex()
                        .px_2p5()
                        .py_1()
                        .gap_1p5()
                        .items_center()
                        .rounded_md()
                        .bg(tokens.info.bg)
                        .border_1()
                        .border_color(tokens.info.border)
                        .child(
                            Icon::new(LucideIcon::GitBranch)
                                .size(px(12.))
                                .text_color(tokens.info.fg),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_xs()
                                .text_color(tokens.info.fg)
                                .child("基于 ~/.arbiter/tmp-merge-worktrees/ 临时 Detached Worktree 执行，不污染当前分支与主仓目录"),
                        ),
                )
            }),
    );

    // 脏工作树提醒与一键 Stash 全部脏仓
    let any_dirty_repo = app.git_ops_dirty_repos.values().any(|&d| d);
    if is_push && (app.git_ops_dirty_warning.is_some() || any_dirty_repo) {
        right_panel = right_panel.child(
            h_flex()
                .flex_shrink_0()
                .px_2p5()
                .py_1p5()
                .gap_2()
                .items_start()
                .rounded_md()
                .bg(tokens.warning.bg)
                .border_1()
                .border_color(tokens.warning.border)
                .child(
                    Icon::new(LucideIcon::TriangleAlert)
                        .size(px(14.))
                        .text_color(tokens.warning.fg),
                )
                .child(
                    div()
                        .flex_1()
                        .text_xs()
                        .text_color(tokens.warning.fg)
                        .child("存在未提交改动：本次合入源为当前分支已提交 HEAD（未提交修改不会合入，隔离 Worktree 执行不污染当前工作树）。"),
                ),
        );
    } else if !is_push && (app.git_ops_dirty_prompt || !dirty_repos.is_empty()) {
        let prompt_msg = if !dirty_repos.is_empty() {
            format!(
                "以下待合并仓库存在未提交改动，拉入当前分支前需先暂存（Stash）：{}",
                dirty_repos.join("、")
            )
        } else {
            app.git_ops_dirty_warning.clone().unwrap_or_else(|| {
                "当前工作区存在未提交改动，已阻断普通合并。请先暂存（Stash）后再继续。"
                    .to_string()
            })
        };
        right_panel = right_panel.child(
            v_flex()
                .flex_shrink_0()
                .px_2p5()
                .py_2()
                .gap_1p5()
                .rounded_md()
                .bg(tokens.warning.bg)
                .border_1()
                .border_color(tokens.warning.border)
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::TriangleAlert)
                                .size(px(14.))
                                .text_color(tokens.warning.fg),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tokens.warning.fg)
                                .child(prompt_msg),
                        ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .child(Input::new(&app.git_stash_msg_input).small()),
                        )
                        .child(
                            Button::new("modal-git-stash-all-continue")
                                .primary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Archive)
                                .label("一键 Stash 全部脏仓并继续")
                                .disabled(app.busy_merge_ops)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.stash_all_dirty_and_continue_batch_merge(cx);
                                })),
                        ),
                ),
        );
    } else if !is_push && let Some(warn_msg) = &app.git_ops_dirty_warning {
        right_panel = right_panel.child(
            h_flex()
                .flex_shrink_0()
                .px_2p5()
                .py_1p5()
                .gap_1p5()
                .items_center()
                .rounded_md()
                .bg(tokens.warning.bg)
                .border_1()
                .border_color(tokens.warning.border)
                .child(
                    Icon::new(LucideIcon::TriangleAlert)
                        .size(px(13.))
                        .text_color(tokens.warning.fg),
                )
                .child(
                    div()
                        .flex_1()
                        .text_xs()
                        .text_color(tokens.warning.fg)
                        .child(warn_msg.clone()),
                ),
        );
    }

    if let Some(err) = &app.git_ops_error {
        right_panel = right_panel.child(
            h_flex()
                .flex_shrink_0()
                .px_2p5()
                .py_1p5()
                .gap_1p5()
                .items_start()
                .rounded_md()
                .bg(tokens.danger.bg)
                .border_1()
                .border_color(tokens.danger.border)
                .child(
                    Icon::new(LucideIcon::CircleAlert)
                        .size(px(13.))
                        .text_color(tokens.danger.fg),
                )
                .child(
                    div()
                        .flex_1()
                        .text_xs()
                        .text_color(tokens.danger.fg)
                        .child(err.clone()),
                ),
        );
    }

    if let Some(pending) = app.git_ops_pending_delete.clone() {
        let (title_msg, bare_branch_name) = match &pending.target {
            PendingDeleteBranchTarget::Local { repo_name, branch } => (
                format!("确认删除 [{repo_name}] 的本地分支「{branch}」？"),
                branch.as_str(),
            ),
            PendingDeleteBranchTarget::Remote {
                repo_name,
                remote,
                branch,
            } => (
                format!(
                    "确认删除 [{repo_name}] 的远端分支「{remote}/{branch}」？（执行 git push {remote} --delete {branch}，不可撤销）"
                ),
                branch.as_str(),
            ),
            PendingDeleteBranchTarget::UnifiedRemote {
                repos,
                remote,
                branch,
            } => (
                format!(
                    "确认批量删除 {} 个仓库（{}）的远端分支「{remote}/{branch}」？（不可撤销）",
                    repos.len(),
                    repos.join("、")
                ),
                branch.as_str(),
            ),
        };
        let is_protected_name = matches!(
            bare_branch_name,
            "main" | "master" | "develop" | "dev"
        );
        let needs_force = pending.needs_force;
        let deleting = app.git_ops_deleting_branch;
        right_panel = right_panel.child(
            v_flex()
                .flex_shrink_0()
                .px_2p5()
                .py_2()
                .gap_1p5()
                .rounded_md()
                .bg(tokens.danger.bg)
                .border_1()
                .border_color(tokens.danger.border)
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w(px(0.))
                                .gap_1p5()
                                .items_center()
                                .child(
                                    Icon::new(LucideIcon::TriangleAlert)
                                        .size(px(14.))
                                        .text_color(tokens.danger.fg),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(tokens.danger.fg)
                                        .child(title_msg),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .gap_1p5()
                                .child(
                                    Button::new("modal-git-del-cancel")
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .label("取消")
                                        .disabled(deleting)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_delete_git_branch(cx);
                                        })),
                                )
                                .child(
                                    Button::new("modal-git-del-confirm")
                                        .danger()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::Trash)
                                        .label(if deleting {
                                            "删除中...".to_string()
                                        } else if needs_force {
                                            "强制删除 (-D)".to_string()
                                        } else {
                                            "确认删除".to_string()
                                        })
                                        .disabled(deleting)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.confirm_delete_git_branch(needs_force, cx);
                                        })),
                                ),
                        ),
                )
                .when(is_protected_name, |el| {
                    el.child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tokens.danger.fg)
                            .child("注意：该分支为常见主干/保护分支，请再次核实后再删除！"),
                    )
                })
                .when(needs_force, |el| {
                    el.when_some(pending.last_error.clone(), |el2, err_txt| {
                        el2.child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(tokens.danger.fg)
                                .child(err_txt),
                        )
                    })
                }),
        );
    }

    let filter_kw = app
        .git_ops_branch_filter
        .read(cx)
        .value()
        .trim()
        .to_lowercase();

    if repo_items.is_empty() {
        right_panel = right_panel.child(
            div()
                .p_4()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("当前工作区暂无可识别 Git 仓库"),
        );
    } else if is_unified_mode {
        // 模式 A：汇总全部仓库远端分支，标注命中仓数，点击全仓联动
        let mut unified_map: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        for (rname, _, _) in &repo_items {
            let Some(cat) = app.git_ops_catalogs.get(rname) else {
                continue;
            };
            for group in &cat.remote_branches {
                let prefix = format!("{}/", group.remote);
                for rb in &group.branches {
                    let full_rb = if rb.starts_with(&prefix) {
                        rb.clone()
                    } else {
                        format!("{prefix}{rb}")
                    };
                    let entry = unified_map.entry(full_rb).or_default();
                    if !entry.contains(rname) {
                        entry.push(rname.clone());
                    }
                }
            }
        }
        let total_repos = repo_items.len();
        let mut aggregated: Vec<(String, Vec<String>)> = unified_map
            .into_iter()
            .filter(|(rb, _)| filter_kw.is_empty() || rb.to_lowercase().contains(&filter_kw))
            .collect();
        aggregated.sort_by(|(a_name, a_repos), (b_name, b_repos)| {
            b_repos.len().cmp(&a_repos.len()).then_with(|| a_name.cmp(b_name))
        });

        right_panel = right_panel.child(
            h_flex()
                .flex_shrink_0()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(Input::new(&app.git_ops_branch_filter).small()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("已汇总 {} 个远端分支", aggregated.len())),
                ),
        );

        let mut unified_list = v_flex()
            .id("modal-git-unified-branches-col")
            .flex_1()
            .min_h(px(110.))
            .overflow_y_scroll()
            .p_1p5()
            .gap_1()
            .rounded_md()
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border);

        if app.git_ops_catalogs.is_empty() && any_loading_repos {
            unified_list = unified_list.child(
                div()
                    .p_3()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("正在并发拉取各仓库远端分支目录..."),
            );
        } else if aggregated.is_empty() {
            unified_list = unified_list.child(
                div()
                    .p_3()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if filter_kw.is_empty() {
                        "暂未发现可用远端分支，请先点击「刷新全部分支」"
                    } else {
                        "未找到匹配的远端分支"
                    }),
            );
        } else {
            for (idx, (full_rb, matched_repos)) in aggregated.into_iter().take(120).enumerate() {
                let hit_cnt = matched_repos.len();
                let is_sel = unified_rb_opt.as_deref() == Some(full_rb.as_str());
                let full_rb_click = full_rb.clone();
                let full_rb_del = full_rb.clone();
                let matched_repos_del = matched_repos.clone();
                let hit_tone = if hit_cnt == total_repos {
                    &tokens.success
                } else {
                    &tokens.warning
                };
                unified_list = unified_list.child(
                    h_flex()
                        .id(SharedString::from(format!("modal-git-unified-rb-{idx}")))
                        .flex_shrink_0()
                        .px_2()
                        .py_1()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .rounded_sm()
                        .cursor_pointer()
                        .bg(if is_sel {
                            tokens.row_active
                        } else {
                            theme.background
                        })
                        .border_1()
                        .border_color(if is_sel {
                            theme.primary
                        } else {
                            theme.border
                        })
                        .hover(|s| s.bg(tokens.row_hover))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.busy_merge_ops || this.git_ops_deleting_branch {
                                return;
                            }
                            this.select_git_ops_unified_remote_branch(full_rb_click.clone(), cx);
                        }))
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w(px(0.))
                                .gap_1p5()
                                .items_center()
                                .child(
                                    Icon::new(LucideIcon::Globe)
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
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(if is_sel {
                                            theme.primary
                                        } else {
                                            theme.foreground
                                        })
                                        .truncate()
                                        .child(full_rb),
                                ),
                        )
                        .child(ui_tokens::status_pill(
                            format!("{hit_cnt}/{total_repos} 仓"),
                            hit_tone,
                        ))
                        .when(is_sel, |el| {
                            el.child(
                                Icon::new(LucideIcon::Check)
                                    .size(px(12.))
                                    .text_color(theme.primary),
                            )
                        })
                        .when_some(
                            full_rb_del
                                .split_once('/')
                                .map(|(r, b)| (r.to_string(), b.to_string())),
                            |el, (rem_del, bare_del)| {
                                el.child(
                                    Button::new(SharedString::from(format!(
                                        "modal-git-unified-rb-del-{idx}"
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Trash)
                                    .tooltip("删除此远端分支（全部命中仓库）")
                                    .disabled(busy_ops)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.request_delete_git_branch(
                                            PendingDeleteBranchTarget::UnifiedRemote {
                                                repos: matched_repos_del.clone(),
                                                remote: rem_del.clone(),
                                                branch: bare_del.clone(),
                                            },
                                            cx,
                                        );
                                    })),
                                )
                            },
                        ),
                );
            }
        }
        right_panel = right_panel.child(unified_list);

        if let Some(ref urb) = unified_rb_opt {
            let mut match_overview = v_flex()
                .id("modal-git-unified-match-overview")
                .flex_shrink_0()
                .max_h(px(110.))
                .overflow_y_scroll()
                .p_2()
                .gap_1()
                .rounded_md()
                .bg(theme.popover)
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(format!("统一分支 {urb} 全仓匹配状态")),
                );
            for (rname, branch_opt, _) in &repo_items {
                let plan = app.git_ops_repo_plans.get(rname);
                let matched = plan.is_some_and(|p| {
                    p.enabled && p.branch.as_deref().is_some_and(|b| !b.trim().is_empty())
                });
                let cur_b = app
                    .git_ops_catalogs
                    .get(rname)
                    .map(|c| c.current_branch.clone())
                    .or_else(|| branch_opt.clone())
                    .unwrap_or_else(|| "HEAD".to_string());
                match_overview = match_overview.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(rname.clone()),
                        )
                        .child(if matched {
                            ui_tokens::status_pill(
                                if is_push {
                                    format!("{cur_b} → {urb}")
                                } else {
                                    format!("{urb} → {cur_b}")
                                },
                                &tokens.success,
                            )
                        } else {
                            ui_tokens::status_pill("无此分支（自动跳过）", &tokens.warning)
                        }),
                );
            }
            right_panel = right_panel.child(match_overview);
        }
    } else if let Some(repo_name) = selected_repo.clone() {
        // 模式 B：逐仓配置目标/来源分支与 Remote（切换左侧仓库保留各仓计划）
        let repo_plan = app
            .git_ops_repo_plans
            .get(&repo_name)
            .cloned()
            .unwrap_or_default();
        let cur_sel_remote = repo_plan
            .remote
            .clone()
            .or_else(|| app.git_ops_selected_remote.clone());
        let cur_sel_branch = repo_plan
            .branch
            .clone()
            .or_else(|| app.git_ops_selected_branch.clone());
        let rn_refresh = repo_name.clone();

        right_panel = right_panel.child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(repo_name.clone()),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .px_2()
                                .py(px(2.))
                                .rounded_sm()
                                .bg(theme.primary.opacity(0.14))
                                .child(
                                    Icon::new(LucideIcon::GitBranch)
                                        .size(px(11.))
                                        .text_color(theme.primary),
                                )
                                .child(
                                    div()
                                        .font_family("Menlo")
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.primary)
                                        .child(format!("当前分支: {cur_branch_label}")),
                                ),
                        )
                        .when_some(selected_status_ab, |el, (ahead, behind)| {
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("↑{ahead} ↓{behind}")),
                            )
                        }),
                )
                .child(
                    Button::new("modal-git-refresh-branches")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::RefreshCw)
                        .label("刷新本仓")
                        .disabled(app.git_ops_loading_branches || app.busy_merge_ops)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.load_git_ops_branches(&rn_refresh, cx);
                        })),
                ),
        );

        let mut filter_bar = h_flex()
            .flex_shrink_0()
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(Input::new(&app.git_ops_branch_filter).small()),
            );

        if is_push && let Some(cat) = &catalog && !cat.remotes.is_empty() {
            let mut rem_row = h_flex().flex_shrink_0().gap_1().items_center().child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("推送 Remote:"),
            );
            let cur_rem = cur_sel_remote
                .as_deref()
                .unwrap_or(default_remote.as_str());
            for (ri, rname) in cat.remotes.iter().enumerate() {
                let active_r = rname == cur_rem;
                let r_click = rname.clone();
                let rn_rem = repo_name.clone();
                let br_keep = cur_sel_branch.clone();
                rem_row = rem_row.child(
                    div()
                        .id(SharedString::from(format!("modal-git-rem-pill-{ri}")))
                        .px_2()
                        .py(px(2.))
                        .rounded_sm()
                        .cursor_pointer()
                        .border_1()
                        .border_color(if active_r {
                            theme.primary
                        } else {
                            theme.border
                        })
                        .bg(if active_r {
                            theme.primary.opacity(0.14)
                        } else {
                            theme.background
                        })
                        .text_xs()
                        .text_color(if active_r {
                            theme.primary
                        } else {
                            theme.foreground
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_git_ops_repo_selection(
                                rn_rem.clone(),
                                Some(r_click.clone()),
                                br_keep.clone(),
                                cx,
                            );
                        }))
                        .child(rname.clone()),
                );
            }
            filter_bar = filter_bar.child(rem_row);
        }
        right_panel = right_panel.child(filter_bar);

        let mut branches_list = v_flex()
            .id("modal-git-branches-col")
            .flex_1()
            .min_h(px(120.))
            .overflow_y_scroll()
            .p_1p5()
            .gap_1()
            .rounded_md()
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border);

        if (app.git_ops_loading_branches || app.git_ops_loading_repos.contains(&repo_name))
            && catalog.is_none()
        {
            branches_list = branches_list.child(
                div()
                    .p_3()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("正在拉取仓库本地与远端分支目录..."),
            );
        } else if let Some(cat) = &catalog {
            let mut rendered_count = 0usize;

            for (gi, group) in cat.remote_branches.iter().enumerate() {
                let matched: Vec<&String> = group
                    .branches
                    .iter()
                    .filter(|b| filter_kw.is_empty() || b.to_lowercase().contains(&filter_kw))
                    .take(80)
                    .collect();
                if matched.is_empty() {
                    continue;
                }
                rendered_count += matched.len();
                branches_list = branches_list.child(
                    div()
                        .flex_shrink_0()
                        .px_1p5()
                        .pt_1()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(format!("远端 {} ({})", group.remote, matched.len())),
                );
                for (bi, rb) in matched.into_iter().enumerate() {
                    let bare = rb
                        .strip_prefix(&format!("{}/", group.remote))
                        .unwrap_or(rb.as_str())
                        .to_string();
                    let is_sel = cur_sel_remote.as_deref() == Some(group.remote.as_str())
                        && cur_sel_branch.as_deref() == Some(bare.as_str());
                    let rem_c = group.remote.clone();
                    let bare_c = bare.clone();
                    let rn_rb = repo_name.clone();
                    let rem_del = group.remote.clone();
                    let bare_del = bare.clone();
                    let rn_del = repo_name.clone();
                    branches_list = branches_list.child(
                        h_flex()
                            .id(SharedString::from(format!("modal-git-rb-{gi}-{bi}")))
                            .flex_shrink_0()
                            .px_2()
                            .py_1()
                            .gap_2()
                            .items_center()
                            .justify_between()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(if is_sel {
                                tokens.row_active
                            } else {
                                theme.background
                            })
                            .border_1()
                            .border_color(if is_sel {
                                theme.primary
                            } else {
                                theme.border
                            })
                            .hover(|s| s.bg(tokens.row_hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_git_ops_repo_selection(
                                    rn_rb.clone(),
                                    Some(rem_c.clone()),
                                    Some(bare_c.clone()),
                                    cx,
                                );
                            }))
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        Icon::new(LucideIcon::Globe)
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
                                            .font_family("Menlo")
                                            .text_xs()
                                            .text_color(if is_sel {
                                                theme.primary
                                            } else {
                                                theme.foreground
                                            })
                                            .truncate()
                                            .child(rb.clone()),
                                    ),
                            )
                            .when(is_sel, |el| {
                                el.child(
                                    Icon::new(LucideIcon::Check)
                                        .size(px(12.))
                                        .text_color(theme.primary),
                                )
                            })
                            .child(
                                Button::new(SharedString::from(format!(
                                    "modal-git-rb-del-{gi}-{bi}"
                                )))
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Trash)
                                .tooltip("删除远端分支")
                                .disabled(busy_ops)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.request_delete_git_branch(
                                        PendingDeleteBranchTarget::Remote {
                                            repo_name: rn_del.clone(),
                                            remote: rem_del.clone(),
                                            branch: bare_del.clone(),
                                        },
                                        cx,
                                    );
                                })),
                            ),
                    );
                }
            }

            let matched_local: Vec<&String> = cat
                .local_branches
                .iter()
                .filter(|b| filter_kw.is_empty() || b.to_lowercase().contains(&filter_kw))
                .take(80)
                .collect();
            if !matched_local.is_empty() {
                rendered_count += matched_local.len();
                branches_list = branches_list.child(
                    div()
                        .flex_shrink_0()
                        .px_1p5()
                        .pt_1()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(format!("本地分支 ({})", matched_local.len())),
                );
                for (li, lb) in matched_local.into_iter().enumerate() {
                    let is_cur = *lb == cat.current_branch;
                    let is_sel = !is_cur
                        && cur_sel_branch.as_deref() == Some(lb.as_str())
                        && (is_push || cur_sel_remote.is_none());
                    let lb_c = lb.clone();
                    let lb_del = lb.clone();
                    let def_rem_c = default_remote.clone();
                    let cur_rem_c = cur_sel_remote.clone();
                    let rn_lb = repo_name.clone();
                    let rn_del = repo_name.clone();
                    let mut row = h_flex()
                        .id(SharedString::from(format!("modal-git-lb-{li}")))
                        .flex_shrink_0()
                        .px_2()
                        .py_1()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .rounded_sm()
                        .bg(if is_sel {
                            tokens.row_active
                        } else if is_cur {
                            theme.muted.opacity(0.45)
                        } else {
                            theme.background
                        })
                        .border_1()
                        .border_color(if is_sel {
                            theme.primary
                        } else {
                            theme.border
                        })
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w(px(0.))
                                .gap_1p5()
                                .items_center()
                                .child(
                                    Icon::new(LucideIcon::GitBranch)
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
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(if is_cur {
                                            theme.muted_foreground
                                        } else if is_sel {
                                            theme.primary
                                        } else {
                                            theme.foreground
                                        })
                                        .truncate()
                                        .child(lb.clone()),
                                ),
                        )
                        .when(is_cur, |el| {
                            el.child(
                                div()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(theme.muted)
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("当前分支"),
                            )
                        })
                        .when(is_sel, |el| {
                            el.child(
                                Icon::new(LucideIcon::Check)
                                    .size(px(12.))
                                    .text_color(theme.primary),
                            )
                        })
                        .when(!is_cur, |el| {
                            el.child(
                                Button::new(SharedString::from(format!("modal-git-lb-del-{li}")))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Trash)
                                    .tooltip("删除本地分支")
                                    .disabled(busy_ops)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.request_delete_git_branch(
                                            PendingDeleteBranchTarget::Local {
                                                repo_name: rn_del.clone(),
                                                branch: lb_del.clone(),
                                            },
                                            cx,
                                        );
                                    })),
                            )
                        });
                    if !is_cur {
                        row = row
                            .cursor_pointer()
                            .hover(|s| s.bg(tokens.row_hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let rem = if this.git_ops_direction == MergeDirection::PullIntoCurrent
                                {
                                    None
                                } else {
                                    cur_rem_c.clone().or_else(|| Some(def_rem_c.clone()))
                                };
                                this.set_git_ops_repo_selection(
                                    rn_lb.clone(),
                                    rem,
                                    Some(lb_c.clone()),
                                    cx,
                                );
                            }));
                    }
                    branches_list = branches_list.child(row);
                }
            }

            if rendered_count == 0 {
                branches_list = branches_list.child(
                    div()
                        .p_3()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("未找到匹配的分支"),
                );
            }
        } else {
            branches_list = branches_list.child(
                div()
                    .p_3()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("点击上方「刷新本仓」或「刷新全部分支」加载可用分支"),
            );
        }

        right_panel = right_panel.child(branches_list);
    }

    let enabled_repos: Vec<(String, String, Option<String>)> = repo_items
        .iter()
        .filter_map(|(rn, _, _)| {
            let p = app.git_ops_repo_plans.get(rn)?;
            if !p.enabled {
                return None;
            }
            let b = p.branch.as_deref()?.trim();
            if b.is_empty() {
                return None;
            }
            Some((rn.clone(), b.to_string(), p.remote.clone()))
        })
        .collect();
    let enabled_count = enabled_repos.len();
    let skipped_count = if is_unified_mode && unified_rb_opt.is_some() {
        repo_items.len().saturating_sub(enabled_count)
    } else {
        0
    };
    let action_preview = if enabled_count == 0 {
        if is_unified_mode {
            if unified_rb_opt.is_none() {
                "请在右侧选择要全仓联动的统一远端分支".to_string()
            } else {
                "所选远端分支在当前工作区各仓库均不存在，无可合并仓库".to_string()
            }
        } else {
            "请至少为 1 个仓库选择目标分支并勾选复选框（切换左侧仓库保留已选计划）".to_string()
        }
    } else {
        let dir_label = if is_push {
            "合入目标并推送"
        } else {
            "拉入当前分支"
        };
        if skipped_count > 0 {
            format!("已就绪 {enabled_count} 仓（{dir_label}），{skipped_count} 仓无此分支将自动跳过")
        } else {
            format!("已就绪 {enabled_count} 仓（{dir_label}）")
        }
    };

    let dirty_pull_blocked = !is_push && (app.git_ops_dirty_prompt || !dirty_repos.is_empty());
    let exec_disabled = busy_ops || enabled_count == 0 || dirty_pull_blocked;
    let exec_tooltip = if enabled_count == 0 {
        Some("请先选择参与批量合并的仓库与目标分支")
    } else if dirty_pull_blocked {
        Some("存在未提交改动的待合并仓库，请先点击「一键 Stash 全部脏仓并继续」")
    } else {
        None
    };

    let mut card = v_flex()
        .id("modal-git-ops-card")
        .relative()
        .occlude()
        .w(px(w))
        .h(px(h))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::GitMerge)
                                .size(px(16.))
                                .text_color(theme.primary),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("多仓分支管理与合并"),
                        ),
                )
                .child(
                    Button::new("modal-git-close")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .disabled(busy_ops)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_git_ops_modal = false;
                            cx.notify();
                        })),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h(px(220.))
                .overflow_hidden()
                .rounded_md()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .child(
                    h_resizable("modal-git-branches-split")
                        .child(
                            resizable_panel()
                                .size(px(230.))
                                .size_range(px(160.)..px(380.))
                                .child(repos_col),
                        )
                        .child(
                            resizable_panel().size_range(px(340.)..Pixels::MAX).child(
                                div()
                                    .size_full()
                                    .overflow_hidden()
                                    .border_l_1()
                                    .border_color(theme.border)
                                    .child(right_panel),
                            ),
                        ),
                ),
        );

    if let Some(results) = &app.batch_merge_summary {
        card = card.child(
            v_flex()
                .flex_shrink_0()
                .p_2p5()
                .gap_1p5()
                .rounded_md()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("最近一次批量合并结果汇总"),
                        )
                        .child(
                            Button::new("modal-git-summary-clear")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::X)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.batch_merge_summary = None;
                                    cx.notify();
                                })),
                        ),
                )
                .child(render_batch_merge_summary_rows(
                    "modal-git-inline-summary",
                    results,
                    &theme,
                    &tokens,
                )),
        );
    }

    let mut exec_btn = Button::new("modal-git-exec-merge")
        .primary()
        .with_size(Size::Small)
        .icon(LucideIcon::GitMerge)
        .label(if app.busy_merge_ops {
            "执行中...".to_string()
        } else {
            format!("批量合并已选（{enabled_count} 仓）")
        })
        .disabled(exec_disabled);
    if let Some(tip) = exec_tooltip {
        exec_btn = exec_btn.tooltip(tip);
    }

    card.child(
        h_flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(action_preview),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Button::new("modal-git-cancel")
                            .ghost()
                            .with_size(Size::Small)
                            .label("取消")
                            .disabled(busy_ops)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_git_ops_modal = false;
                                cx.notify();
                            })),
                    )
                    .child(exec_btn.on_click(cx.listener(|this, _, _, cx| {
                        this.start_batch_merge_action(cx);
                    }))),
            ),
    )
    .child(render_box_resize_grip(
        "git-ops",
        (880.0, 650.0),
        (580.0, 440.0),
        &theme,
        cx,
    ))
    .into_any_element()
}

/// 关于 Arbiter 弹窗（对应原生应用菜单 About Arbiter）
fn render_rename_modal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let is_ws = matches!(app.rename_target, Some(RenameTarget::Workspace { .. }));
    let term_reset_target = match &app.rename_target {
        Some(RenameTarget::Terminal {
            ws_id,
            agent_name,
            has_custom: true,
            ..
        }) => Some((*ws_id, agent_name.clone())),
        _ => None,
    };
    let copy_sid_target: Option<(
        Option<(arbiter_workspace::WorkspaceId, String)>,
        Option<String>,
    )> = match &app.rename_target {
        Some(RenameTarget::Terminal {
            ws_id, agent_name, ..
        }) => {
            let is_ai = app
                .hub
                .workspace_terminals(*ws_id)
                .into_iter()
                .find(|t| t.agent_name == *agent_name)
                .is_some_and(|t| t.provider_id != "shell");
            if is_ai {
                Some((Some((*ws_id, agent_name.clone())), None))
            } else {
                None
            }
        }
        Some(RenameTarget::NativeSession { session_id, .. }) => {
            Some((None, Some(session_id.clone())))
        }
        _ => None,
    };
    let (box_key, def_size, min_size) = if is_ws {
        ("edit-workspace", (540.0, 380.0), (400.0, 300.0))
    } else {
        ("rename", (440.0, 200.0), (340.0, 175.0))
    };
    let (w, h) = app.box_size(box_key, def_size.0, def_size.1);
    let (title, hint_opt): (&'static str, Option<&'static str>) = match &app.rename_target {
        Some(RenameTarget::Project { .. }) => ("重命名项目", None),
        Some(RenameTarget::Workspace { .. }) => ("编辑工作区（名称与提示词）", None),
        Some(RenameTarget::Terminal { .. }) => (
            "重命名终端与会话",
            Some("修改后将同步更新底层 CLI 会话实际名称（如已绑定会话）"),
        ),
        Some(RenameTarget::NativeSession { .. }) => (
            "重命名原生 CLI 会话",
            Some("直接修改本地原生会话记录标题（同步已打开终端）"),
        ),
        Some(RenameTarget::File { .. }) => (
            "重命名文件",
            Some("直接修改工作区内的文件名（同步更新已打开标签与源码高亮）"),
        ),
        None => ("重命名", None),
    };

    let mut card = v_flex()
        .id("modal-rename-card")
        .relative()
        .occlude()
        .overflow_hidden()
        .w(px(w))
        .h(px(h))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(title),
                )
                .child(
                    Button::new("modal-rename-close")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.rename_target = None;
                            cx.notify();
                        })),
                ),
        )
        .child(Input::new(&app.rename_input));

    if let Some(hint) = hint_opt {
        card = card.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(hint),
        );
    }

    if is_ws {
        card = card.child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child("工作区固定提示词（可选，新建终端自动注入）"),
                )
                .child(Textarea::new(&app.ws_prompt_edit_input).h(px(120.)).overflow_hidden().small())
                .child(
                    div()
                        .w_full()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("支持变量: {{project_name}}  {{workspace_name}}  {{agent_name}}  {{cwd}}"),
                ),
        );
    }

    card.child(
        h_flex()
            .mt_auto()
            .gap_2()
            .items_center()
            .justify_between()
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .when_some(term_reset_target, |el, (ws_id, agent_name)| {
                        el.child(
                            Button::new("modal-rename-reset-auto")
                                .ghost()
                                .with_size(Size::Small)
                                .label("恢复自动跟随")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.reset_terminal_custom_title(ws_id, &agent_name, cx);
                                })),
                        )
                    })
                    .when_some(copy_sid_target, |el, (term_opt, native_opt)| {
                        el.child(
                            Button::new("modal-rename-copy-sid")
                                .secondary()
                                .with_size(Size::Small)
                                .icon(LucideIcon::Copy)
                                .label("复制会话 ID")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some((ws_id, agent_name)) = &term_opt {
                                        this.copy_terminal_session_id(*ws_id, agent_name, cx);
                                    } else if let Some(sid) = &native_opt {
                                        let short: String = sid.chars().take(8).collect();
                                        this.copy_text_to_clipboard(
                                            sid.clone(),
                                            &format!("会话 ID ({short})"),
                                            cx,
                                        );
                                    }
                                })),
                        )
                    }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("modal-rename-cancel")
                            .ghost()
                            .with_size(Size::Small)
                            .label("取消")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.rename_target = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("modal-rename-confirm")
                            .primary()
                            .with_size(Size::Small)
                            .label("保存")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.confirm_rename_modal(window, cx);
                            })),
                    ),
            ),
    )
    .child(render_box_resize_grip(
        box_key, def_size, min_size, &theme, cx,
    ))
    .into_any_element()
}

fn render_about_modal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let (w, h) = app.box_size("about", 440.0, 260.0);

    v_flex()
        .id("modal-about-card")
        .relative()
        .occlude()
        .w(px(w))
        .h(px(h))
        .p_5()
        .gap_3()
        .justify_between()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .text_lg()
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.foreground)
                                .child("Arbiter"),
                        )
                        .child(
                            div()
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .bg(theme.primary.opacity(0.15))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.primary)
                                .child(format!(
                                    "v{CURRENT_VERSION} · {}",
                                    current_actual_channel().label()
                                )),
                        ),
                )
                .child(
                    Button::new("modal-about-close")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_about_modal = false;
                            cx.notify();
                        })),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("https://github.com/{DEFAULT_GITHUB_REPO}")),
        )
        .child(
            h_flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("modal-about-check-updates")
                        .secondary()
                        .with_size(Size::Small)
                        .icon(LucideIcon::RefreshCw)
                        .label("检查更新...")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_updater_modal(true, cx);
                        })),
                )
                .child(
                    Button::new("modal-about-ok")
                        .primary()
                        .with_size(Size::Small)
                        .label("关闭")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_about_modal = false;
                            cx.notify();
                        })),
                ),
        )
        .child(render_box_resize_grip(
            "about",
            (440.0, 260.0),
            (360.0, 220.0),
            &theme,
            cx,
        ))
        .into_any_element()
}

/// GitHub Release 更新检查与覆盖升级弹窗
fn render_updater_modal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let (w, h) = app.box_size("updater", 640.0, 520.0);

    let busy = app.updater_busy.is_some();
    let active_channel = app.updater_config.channel;
    let mut summary_box = v_flex().flex_shrink_0().gap_1p5();

    summary_box = summary_box.child(
        h_flex()
            .justify_between()
            .items_center()
            .gap_2()
            .px_2p5()
            .py_1p5()
            .rounded_md()
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child("发布通道"),
                    )
                    .child(
                        ui_tokens::segmented_bar(&theme)
                            .child({
                                let selected = active_channel == ReleaseChannel::Stable;
                                div()
                                    .id("modal-updater-channel-stable")
                                    .px_2()
                                    .py_0p5()
                                    .rounded(px(4.))
                                    .text_xs()
                                    .when(selected, |el| {
                                        el.bg(theme.background)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.foreground)
                                            .shadow_xs()
                                    })
                                    .when(!selected, |el| el.text_color(theme.muted_foreground))
                                    .when(!busy, |el| {
                                        el.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                                            this.switch_update_channel_async(
                                                ReleaseChannel::Stable,
                                                cx,
                                            );
                                        }))
                                    })
                                    .when(busy && !selected, |el| el.opacity(0.5))
                                    .child("正式版")
                            })
                            .child({
                                let selected = active_channel == ReleaseChannel::Beta;
                                div()
                                    .id("modal-updater-channel-beta")
                                    .px_2()
                                    .py_0p5()
                                    .rounded(px(4.))
                                    .text_xs()
                                    .when(selected, |el| {
                                        el.bg(theme.background)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.foreground)
                                            .shadow_xs()
                                    })
                                    .when(!selected, |el| el.text_color(theme.muted_foreground))
                                    .when(!busy, |el| {
                                        el.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                                            this.switch_update_channel_async(
                                                ReleaseChannel::Beta,
                                                cx,
                                            );
                                        }))
                                    })
                                    .when(busy && !selected, |el| el.opacity(0.5))
                                    .child("测试版")
                            }),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("正式版与测试版共享数据目录，仅允许向前升级切换，禁止降级"),
            ),
    );

    if let Some(switch_err) = &app.updater_channel_switch_error {
        summary_box = summary_box.child(
            h_flex()
                .p_2()
                .gap_1p5()
                .items_center()
                .rounded_sm()
                .bg(ui_tokens::banner_danger_bg(&theme))
                .child(
                    Icon::new(LucideIcon::TriangleAlert)
                        .size(px(13.))
                        .text_color(ui_tokens::semantic_danger(&theme)),
                )
                .child(
                    div()
                        .flex_1()
                        .text_xs()
                        .text_color(ui_tokens::semantic_danger(&theme))
                        .child(switch_err.clone()),
                ),
        );
    }

    if let Some(prog) = &app.updater_download_progress {
        let ratio = if prog.total_bytes > 0 {
            (prog.downloaded_bytes as f32 / prog.total_bytes as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let speed_label = if prog.speed_bps > 0 {
            format_speed_human(prog.speed_bps)
        } else if prog.downloaded_bytes == 0 {
            "连接中...".to_string()
        } else {
            "处理中...".to_string()
        };
        let size_label = if prog.total_bytes > 0 {
            format!(
                "{} / {}",
                format_bytes_human(prog.downloaded_bytes),
                format_bytes_human(prog.total_bytes)
            )
        } else {
            format_bytes_human(prog.downloaded_bytes)
        };
        let pct_label = if prog.total_bytes > 0 {
            format!("{:.0}%", ratio * 100.0)
        } else {
            String::new()
        };

        summary_box = summary_box.child(
            v_flex()
                .p_2p5()
                .gap_1p5()
                .rounded_md()
                .bg(theme.primary.opacity(0.08))
                .border_1()
                .border_color(theme.primary.opacity(0.28))
                .child(
                    h_flex()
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
                                    Icon::new(LucideIcon::Download)
                                        .size(px(13.))
                                        .text_color(theme.primary),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .truncate()
                                        .child(prog.phase.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.primary)
                                .child(speed_label),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(7.))
                        .rounded_full()
                        .bg(theme.secondary)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(ratio))
                                .rounded_full()
                                .bg(theme.primary),
                        ),
                )
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(size_label)
                        .child(pct_label),
                ),
        );
    } else if let Some(busy) = &app.updater_busy {
        summary_box = summary_box.child(
            h_flex()
                .p_2()
                .gap_1p5()
                .items_center()
                .rounded_sm()
                .bg(theme.primary.opacity(0.12))
                .child(
                    Icon::new(LucideIcon::Clock)
                        .size(px(13.))
                        .text_color(theme.primary),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.primary)
                        .child(busy.clone()),
                ),
        );
    }

    let mut notes_body: Option<String> = None;
    let mut fallback_msg: Option<(bool, String)> = None;

    match &app.updater_result {
        Some(Ok(rel)) => {
            if let Some(hint) = &rel.empty_repo_hint {
                fallback_msg = Some((false, hint.clone()));
            } else {
                let is_ready_for_this = app.updater_installed_app.is_some()
                    && app.updater_ready_tag.as_deref() == Some(rel.latest_tag.as_str());
                let ch_label = rel.channel.label();
                let (status_icon, status_line, status_color): (LucideIcon, String, Hsla) =
                    if is_ready_for_this {
                        (
                            LucideIcon::CircleCheck,
                            format!(
                                "{} {} 已准备就绪（当前 v{}），重启后生效",
                                ch_label, rel.latest_tag, rel.current_version
                            ),
                            ui_tokens::semantic_success(&theme),
                        )
                    } else if rel.blocked_reason.is_some() {
                        (
                            LucideIcon::TriangleAlert,
                            format!(
                                "{} {} 当前不可切换（当前版本 v{}）",
                                ch_label, rel.latest_tag, rel.current_version
                            ),
                            ui_tokens::semantic_danger(&theme),
                        )
                    } else if rel.has_update {
                        (
                            LucideIcon::Sparkles,
                            format!(
                                "发现{}新版本 {}（当前版本 v{}）",
                                ch_label, rel.latest_tag, rel.current_version
                            ),
                            ui_tokens::semantic_success(&theme),
                        )
                    } else {
                        (
                            LucideIcon::CircleCheck,
                            format!("当前 v{} 已是{}最新版本", rel.current_version, ch_label),
                            theme.foreground,
                        )
                    };
                summary_box = summary_box.child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    Icon::new(status_icon)
                                        .size(px(14.))
                                        .text_color(status_color),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(status_color)
                                        .child(status_line),
                                ),
                        )
                        .when(!rel.published_at.is_empty(), |el| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("发布时间: {}", rel.published_at)),
                            )
                        }),
                );
                if let Some(reason) = &rel.blocked_reason {
                    summary_box = summary_box.child(
                        h_flex()
                            .p_2()
                            .gap_1p5()
                            .items_center()
                            .rounded_sm()
                            .bg(ui_tokens::banner_danger_bg(&theme))
                            .child(
                                Icon::new(LucideIcon::TriangleAlert)
                                    .size(px(13.))
                                    .text_color(ui_tokens::semantic_danger(&theme)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(ui_tokens::semantic_danger(&theme))
                                    .child(reason.clone()),
                            ),
                    );
                }
                if let Some(asset) = &rel.matched_asset {
                    let mb = (asset.size as f64) / (1024.0 * 1024.0);
                    summary_box = summary_box.child(
                        div()
                            .text_xs()
                            .text_color(theme.primary)
                            .child(format!("安装包: {} ({:.2} MB)", asset.name, mb)),
                    );
                } else {
                    summary_box = summary_box.child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(
                                Icon::new(LucideIcon::TriangleAlert)
                                    .size(px(13.))
                                    .text_color(ui_tokens::semantic_warning(&theme)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(ui_tokens::semantic_warning(&theme))
                                    .child("未匹配到当前系统架构的安装包"),
                            ),
                    );
                }
                if !rel.body.trim().is_empty() {
                    notes_body = Some(rel.body.clone());
                } else {
                    fallback_msg = Some((false, "该版本暂未填写更新说明".to_string()));
                }
            }
        }
        Some(Err(err)) => {
            fallback_msg = Some((true, format!("检查更新出错:\n{err}")));
        }
        None => {
            fallback_msg = Some((false, "点击「检查更新」获取最新版本".to_string()));
        }
    }

    let content_area: AnyElement = if let Some(md_notes) = notes_body {
        v_flex()
            .flex_1()
            .min_h(px(160.))
            .overflow_hidden()
            .rounded_md()
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .px_3()
            .py_2()
            .child(
                TextView::markdown("updater-release-notes", md_notes)
                    .plugin(FrontmatterPlugin)
                    .scrollable(true)
                    .selectable(true)
                    .on_link_click(|url, _, _, cx| {
                        let target: &str = url.as_ref();
                        cx.open_url(target);
                    })
                    .size_full(),
            )
            .into_any_element()
    } else {
        let (is_err, msg) = fallback_msg.unwrap_or((false, String::new()));
        div()
            .flex_1()
            .min_h(px(120.))
            .p_3()
            .rounded_md()
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .p_2()
                    .rounded_sm()
                    .when(is_err, |el| el.bg(ui_tokens::banner_danger_bg(&theme)))
                    .text_xs()
                    .text_color(if is_err {
                        ui_tokens::semantic_danger(&theme)
                    } else {
                        theme.muted_foreground
                    })
                    .child(msg),
            )
            .into_any_element()
    };

    let is_ready_for_latest = app.updater_installed_app.is_some()
        && matches!(
            &app.updater_result,
            Some(Ok(rel)) if app.updater_ready_tag.as_deref() == Some(rel.latest_tag.as_str())
        );
    let can_install = app.updater_busy.is_none()
        && !is_ready_for_latest
        && matches!(
            &app.updater_result,
            Some(Ok(rel))
                if rel.has_update && rel.blocked_reason.is_none() && rel.matched_asset.is_some()
        );
    let can_reinstall_same = app.updater_busy.is_none()
        && matches!(
            &app.updater_result,
            Some(Ok(rel))
                if !rel.has_update && rel.blocked_reason.is_none() && rel.matched_asset.is_some()
        );
    let ignore_tag_opt = if app.updater_busy.is_none() && app.updater_installed_app.is_none() {
        match &app.updater_result {
            Some(Ok(rel))
                if rel.has_update
                    && rel.blocked_reason.is_none()
                    && app.updater_config.dismissed_tag.as_deref()
                        != Some(rel.latest_tag.as_str()) =>
            {
                Some(rel.latest_tag.clone())
            }
            _ => None,
        }
    } else {
        None
    };
    let releases_url = format!("https://github.com/{DEFAULT_GITHUB_REPO}/releases");

    v_flex()
        .id("modal-updater-card")
        .relative()
        .occlude()
        .w(px(w))
        .h(px(h))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(format!(
                            "检查更新 (v{CURRENT_VERSION} · {})",
                            current_actual_channel().label()
                        )),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            h_flex()
                                .id("modal-updater-auto-check")
                                .gap_1p5()
                                .items_center()
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.accent))
                                .child(render_modern_checkbox(
                                    app.updater_config.auto_check,
                                    &theme,
                                ))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.foreground)
                                        .child("自动检查更新"),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_auto_check_update(cx);
                                })),
                        )
                        .child(
                            h_flex()
                                .id("modal-updater-auto-download")
                                .gap_1p5()
                                .items_center()
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.accent))
                                .tooltip(|window, cx| {
                                    Tooltip::new(
                                        "发现新版本后自动在后台下载并准备更新，完成后点击重启生效",
                                    )
                                    .build(window, cx)
                                })
                                .child(render_modern_checkbox(
                                    app.updater_config.auto_download,
                                    &theme,
                                ))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.foreground)
                                        .child("允许后台更新"),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_auto_download_update(cx);
                                })),
                        )
                        .child(
                            Button::new("modal-updater-close")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::X)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_updater_modal = false;
                                    cx.notify();
                                })),
                        ),
                ),
        )
        .child(summary_box)
        .child(content_area)
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .justify_between()
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(
                            Button::new("modal-updater-open-web")
                                .ghost()
                                .with_size(Size::Small)
                                .icon(LucideIcon::ExternalLink)
                                .label("打开 Releases 页面")
                                .on_click(cx.listener(move |_, _, _, _| {
                                    #[cfg(target_os = "macos")]
                                    let _ = std::process::Command::new("open")
                                        .arg(&releases_url)
                                        .spawn();
                                    #[cfg(target_os = "windows")]
                                    let _ = std::process::Command::new("cmd")
                                        .args(["/C", "start", "", &releases_url])
                                        .spawn();
                                    #[cfg(all(
                                        not(target_os = "macos"),
                                        not(target_os = "windows")
                                    ))]
                                    let _ = std::process::Command::new("xdg-open")
                                        .arg(&releases_url)
                                        .spawn();
                                })),
                        )
                        .when_some(ignore_tag_opt, |el, ig_tag| {
                            el.child(
                                Button::new("modal-updater-ignore")
                                    .ghost()
                                    .with_size(Size::Small)
                                    .label("忽略此版本")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.ignore_update_tag(ig_tag.clone(), cx);
                                        this.show_updater_modal = false;
                                        cx.notify();
                                    })),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .when(app.updater_busy.is_none(), |el| {
                            el.child(
                                Button::new("modal-updater-check")
                                    .secondary()
                                    .with_size(Size::Small)
                                    .icon(LucideIcon::RefreshCw)
                                    .label("检查更新")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.check_github_update_async(false, cx);
                                    })),
                            )
                        })
                        .when(can_install, |el| {
                            el.child(
                                Button::new("modal-updater-install")
                                    .primary()
                                    .with_size(Size::Small)
                                    .icon(LucideIcon::Download)
                                    .label("下载并安装")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.install_github_update_async(cx);
                                    })),
                            )
                        })
                        .when(can_reinstall_same, |el| {
                            el.child(
                                Button::new("modal-updater-reinstall")
                                    .secondary()
                                    .with_size(Size::Small)
                                    .label("重新安装")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.install_github_update_async(cx);
                                    })),
                            )
                        })
                        .when_some(app.updater_installed_app.clone(), |el, inst_path| {
                            if app.updater_installed_replaced {
                                el.child(
                                    Button::new("modal-updater-relaunch")
                                        .primary()
                                        .with_size(Size::Small)
                                        .icon(LucideIcon::RefreshCw)
                                        .label("立即重启")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.relaunch_updated_app_action(cx);
                                        })),
                                )
                            } else {
                                el.child(
                                    Button::new("modal-updater-open-pkg-dir")
                                        .primary()
                                        .with_size(Size::Small)
                                        .icon(LucideIcon::FolderOpen)
                                        .label("打开安装包目录")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let dir = inst_path.parent().unwrap_or(&inst_path);
                                            this.open_path_in_os(dir, cx);
                                        })),
                                )
                            }
                        }),
                ),
        )
        .child(render_box_resize_grip(
            "updater",
            (640.0, 520.0),
            (480.0, 360.0),
            &theme,
            cx,
        ))
        .into_any_element()
}

fn format_session_relative_time(ts_secs: i64) -> String {
    if ts_secs <= 0 {
        return "-".to_string();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let diff = (now - ts_secs).max(0);
    if diff < 60 {
        "刚刚".to_string()
    } else if diff < 3600 {
        format!("{} 分钟前", diff / 60)
    } else if diff < 86_400 {
        format!("{} 小时前", diff / 3600)
    } else {
        format!("{} 天前", diff / 86_400)
    }
}

/// CLI 原生会话管理弹窗（扫描各 CLI 本地历史会话、严格工作区筛选、重命名与安全清理）
fn render_sessions_modal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let (w, h) = app.box_size("sessions", 760.0, 540.0);
    let filter = app
        .session_filter_input
        .read(cx)
        .value()
        .trim()
        .to_lowercase();

    let configured_providers: Vec<_> = app
        .plugin_host
        .available_providers()
        .into_iter()
        .filter(|p| p.id != "shell")
        .collect();
    if !configured_providers.is_empty()
        && !configured_providers
            .iter()
            .any(|p| p.id == app.session_manual_provider_id)
    {
        app.session_manual_provider_id = configured_providers
            .iter()
            .find(|p| p.id == app.selected_provider_id)
            .or_else(|| configured_providers.first())
            .map(|p| p.id.clone())
            .unwrap_or_default();
    }
    let selected_pid = app.session_manual_provider_id.clone();
    let selected_pname = configured_providers
        .iter()
        .find(|p| p.id == selected_pid)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "暂无可用 CLI".to_string());
    let app_weak = cx.weak_entity();
    let live_terminals = app
        .active_workspace_id
        .map(|ws_id| app.hub.workspace_terminals(ws_id))
        .unwrap_or_default();

    let filtered: Vec<_> = app
        .discovered_sessions
        .iter()
        .filter(|s| {
            if app.sessions_only_current_ws && !s.matches_workspace {
                return false;
            }
            let cwd_str = s
                .cwd
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !filter.is_empty() {
                let hit = s.title.to_lowercase().contains(&filter)
                    || s.session_id.to_lowercase().contains(&filter)
                    || s.provider_id.to_lowercase().contains(&filter)
                    || cwd_str.to_lowercase().contains(&filter);
                if !hit {
                    return false;
                }
            }
            true
        })
        .cloned()
        .collect();

    let mut list_box = v_flex()
        .id("sessions-list-scroll")
        .flex_1()
        .min_h(px(120.))
        .overflow_y_scroll()
        .p_2()
        .gap_1p5()
        .rounded_lg()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border);

    if app.sessions_loading && filtered.is_empty() {
        list_box = list_box.child(
            div()
                .p_4()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("正在扫描本地 CLI 历史会话..."),
        );
    } else if filtered.is_empty() {
        list_box = list_box.child(
            div()
                .p_4()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(
                    "当前工作区暂无匹配的本地 CLI 会话（可尝试关闭“仅当前工作区”筛选或按 ID 接入）",
                ),
        );
    } else {
        for (idx, sess) in filtered.iter().enumerate() {
            let short_id: String = sess.session_id.chars().take(12).collect();
            let rel_time = if sess.sort_ts > 0 {
                format_session_relative_time(sess.sort_ts as i64)
            } else if sess.updated_label.is_empty() {
                "-".to_string()
            } else {
                sess.updated_label.clone()
            };
            let sess_cwd_str = sess
                .cwd
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let resolved_import_pid = configured_providers
                .iter()
                .find(|p| p.id == sess.provider_id)
                .or_else(|| {
                    configured_providers.iter().find(|p| {
                        std::path::Path::new(p.bin.trim())
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .is_some_and(|stem| stem.eq_ignore_ascii_case(&sess.provider_id))
                    })
                })
                .map(|p| p.id.clone());
            let running_agent = live_terminals
                .iter()
                .find(|t| {
                    t.is_alive()
                        && t.provider_id == sess.provider_id
                        && t.session_id().as_deref() == Some(sess.session_id.as_str())
                })
                .map(|t| t.agent_name.clone());

            let import_sid = sess.session_id.clone();
            let del_pid = sess.provider_id.clone();
            let del_sid = sess.session_id.clone();
            let rename_pid = sess.provider_id.clone();
            let rename_sid = sess.session_id.clone();
            let rename_cwd = sess.cwd.clone();
            let id_copy = sess.session_id.clone();
            let title_str = if sess.title.trim().is_empty() {
                short_id.clone()
            } else {
                sess.title.clone()
            };
            let title_import = title_str.clone();
            let title_rename = title_str.clone();
            let title_del = title_str.clone();
            let cwd_tip = if sess_cwd_str.is_empty() {
                sess.session_id.clone()
            } else {
                format!("{} · {sess_cwd_str}", sess.session_id)
            };

            list_box = list_box.child(
                h_flex()
                    .id(SharedString::from(format!("session-row-{idx}")))
                    .flex_shrink_0()
                    .px_2p5()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .rounded_md()
                    .border_1()
                    .border_color(if running_agent.is_some() {
                        ui_tokens::semantic_success(&theme).opacity(0.35)
                    } else {
                        theme.border
                    })
                    .bg(ui_tokens::card_surface_bg(&theme))
                    .tooltip(move |window, cx| Tooltip::new(cwd_tip.clone()).build(window, cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .px_1p5()
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .bg(theme.primary.opacity(0.14))
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.primary)
                                            .child(sess.provider_id.clone()),
                                    )
                                    .when_some(running_agent.clone(), |el, ag| {
                                        let ok = ui_tokens::semantic_success(&theme);
                                        el.child(
                                            div()
                                                .flex_shrink_0()
                                                .px_1p5()
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .bg(ok.opacity(0.14))
                                                .text_xs()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(ok)
                                                .child(format!("运行中 · @{ag}")),
                                        )
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .truncate()
                                            .child(title_str),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(if sess_cwd_str.is_empty() {
                                        format!("ID: {short_id} · {rel_time}")
                                    } else {
                                        format!("ID: {short_id} · {rel_time} · {sess_cwd_str}")
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_1()
                            .items_center()
                            .when_some(resolved_import_pid, |el, import_pid| {
                                let is_running = running_agent.is_some();
                                let title_for_btn = title_import.clone();
                                el.child(
                                    Button::new(SharedString::from(format!("sess-import-{idx}")))
                                        .primary()
                                        .with_size(Size::XSmall)
                                        .label(if is_running { "定位" } else { "导入恢复" })
                                        .when(!is_running, |b| {
                                            b.tooltip("将该会话导入到当前选中的工作空间并恢复")
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.import_native_session(
                                                import_pid.clone(),
                                                import_sid.clone(),
                                                Some(title_for_btn.clone()),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                            })
                            .child(
                                Button::new(SharedString::from(format!("sess-rename-{idx}")))
                                    .secondary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Pencil)
                                    .tooltip("重命名原生会话")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_rename_modal(
                                            RenameTarget::NativeSession {
                                                provider_id: rename_pid.clone(),
                                                session_id: rename_sid.clone(),
                                                cwd: rename_cwd.clone(),
                                                current_title: title_rename.clone(),
                                                reopen_sessions_modal: true,
                                            },
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("sess-copy-{idx}")))
                                    .secondary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Copy)
                                    .tooltip("复制 Session ID")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.copy_text_to_clipboard(
                                            id_copy.clone(),
                                            "Session ID",
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("sess-del-{idx}")))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Trash)
                                    .tooltip("删除本地会话记录")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.request_delete_native_session(
                                            del_pid.clone(),
                                            del_sid.clone(),
                                            title_del.clone(),
                                            cx,
                                        );
                                    })),
                            ),
                    ),
            );
        }
    }

    let mut card = v_flex()
        .id("modal-sessions-card")
        .relative()
        .occlude()
        .w(px(w))
        .h(px(h))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("CLI 会话管理（导入 / 重命名 / 恢复 / 清理）"),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            Button::new("sessions-refresh-btn")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::RefreshCw)
                                .label("刷新")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.refresh_native_sessions(cx);
                                })),
                        )
                        .child(
                            Button::new("sessions-close-btn")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::X)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.pending_delete_session = None;
                                    this.show_sessions_modal = false;
                                    cx.notify();
                                })),
                        ),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .child(Input::new(&app.session_filter_input).small()),
                )
                .child(
                    Button::new("sessions-scope-toggle")
                        .secondary()
                        .with_size(Size::Small)
                        .label(if app.sessions_only_current_ws {
                            "仅当前工作区"
                        } else {
                            "全部历史会话"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.sessions_only_current_ws = !this.sessions_only_current_ws;
                            cx.notify();
                        })),
                ),
        );

    if let Some((pid, sid, del_title)) = &app.pending_delete_session {
        let danger = ui_tokens::semantic_danger(&theme);
        let short_del: String = sid.chars().take(8).collect();
        card = card.child(
            h_flex()
                .px_3()
                .py_2()
                .gap_2()
                .items_center()
                .justify_between()
                .rounded_md()
                .bg(ui_tokens::banner_danger_bg(&theme))
                .border_1()
                .border_color(danger.opacity(0.35))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_1p5()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::TriangleAlert)
                                .size(px(14.))
                                .text_color(danger),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .truncate()
                                .child(format!(
                                    "确认永久删除 [{pid}] 会话「{del_title}」({short_del})？此操作不可撤销。"
                                )),
                        ),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .flex_shrink_0()
                        .child(
                            Button::new("sessions-del-cancel")
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("取消")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.pending_delete_session = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("sessions-del-confirm")
                                .primary()
                                .with_size(Size::XSmall)
                                .label("确认删除")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_delete_native_session(cx);
                                })),
                        ),
                ),
        );
    }

    card.child(list_box)
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    Button::new("sessions-manual-cli-picker")
                        .secondary()
                        .with_size(Size::Small)
                        .icon(LucideIcon::Terminal)
                        .label(selected_pname)
                        .dropdown_menu(move |mut menu, _, cx| {
                            let providers = app_weak
                                .upgrade()
                                .map(|e| e.read(cx).plugin_host.available_providers())
                                .unwrap_or_default();
                            let cur_pid = app_weak
                                .upgrade()
                                .map(|e| e.read(cx).session_manual_provider_id.clone())
                                .unwrap_or_else(|| selected_pid.clone());
                            if providers.is_empty() {
                                menu = menu.item(
                                    PopupMenuItem::new("暂无已安装并启用的 Agent").disabled(true),
                                );
                            } else {
                                for p in providers {
                                    let pid = p.id.clone();
                                    let checked = pid == cur_pid;
                                    let w = app_weak.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(format!("{} ({})", p.name, p.id))
                                            .checked(checked)
                                            .on_click(move |_, _, cx| {
                                                if let Some(ent) = w.upgrade() {
                                                    ent.update(cx, |this, cx| {
                                                        this.session_manual_provider_id =
                                                            pid.clone();
                                                        cx.notify();
                                                    });
                                                }
                                            }),
                                    );
                                }
                            }
                            menu
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .child(Input::new(&app.session_manual_id_input).small()),
                )
                .child(
                    Button::new("sessions-manual-import-btn")
                        .primary()
                        .with_size(Size::Small)
                        .label("按 ID 接入")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.import_manual_session(window, cx);
                        })),
                ),
        )
        .child(render_box_resize_grip(
            "sessions",
            (760.0, 540.0),
            (540.0, 380.0),
            &theme,
            cx,
        ))
        .into_any_element()
}

/// AI 用量与套餐余量弹窗（严格按需查询：仅在点击弹窗按钮、刷新、或切换筛选条件时采集）
fn render_usage_modal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let (w, h) = app.box_size("usage", 820.0, 600.0);

    let tab_pills = h_flex()
        .p(px(2.))
        .rounded(px(7.))
        .bg(theme.secondary)
        .gap(px(2.))
        .children(
            [
                (UsageModalTab::AgentQuotas, "套餐余量 (按 Agent)"),
                (UsageModalTab::LocalTokens, "本地 Token 消耗"),
            ]
            .into_iter()
            .map(|(tab, title)| {
                let active = app.usage_tab == tab;
                div()
                    .id(SharedString::from(format!("usage-tab-{title}")))
                    .px_2p5()
                    .py_1()
                    .rounded(px(5.))
                    .text_xs()
                    .cursor_pointer()
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .bg(if active {
                        theme.background
                    } else {
                        theme.transparent
                    })
                    .text_color(if active {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .when(active, |el| el.shadow_xs())
                    .child(title)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.usage_tab = tab;
                        cx.notify();
                    }))
            }),
        );

    let range_pills = h_flex()
        .p(px(2.))
        .rounded(px(7.))
        .bg(theme.secondary)
        .gap(px(2.))
        .children(UsageRange::ALL.into_iter().map(|r| {
            let active = app.usage_range == r;
            div()
                .id(SharedString::from(format!("usage-range-{}", r.label())))
                .px_2p5()
                .py_1()
                .rounded(px(5.))
                .text_xs()
                .cursor_pointer()
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .bg(if active {
                    theme.background
                } else {
                    theme.transparent
                })
                .text_color(if active {
                    theme.foreground
                } else {
                    theme.muted_foreground
                })
                .when(active, |el| el.shadow_xs())
                .child(r.label())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.usage_range != r {
                        this.usage_range = r;
                        this.refresh_usage_snapshot(cx);
                    }
                }))
        }));

    let scanned_note = match app.usage_tab {
        UsageModalTab::AgentQuotas => {
            "仅展示已启用 Agent · 点击任意卡片按需查询该 Agent 原生余量（绝不主动轮询）".to_string()
        }
        UsageModalTab::LocalTokens => app
            .usage_snapshot
            .as_ref()
            .and_then(|s| {
                (!s.scanned_at_label.is_empty())
                    .then(|| format!("本地公开账本统计 · 最近更新: {}", s.scanned_at_label))
            })
            .unwrap_or_else(|| "仅统计本地公开会话 Token 消耗记录".to_string()),
    };

    let mut body = v_flex()
        .id("usage-modal-body-scroll")
        .flex_1()
        .min_h(px(160.))
        .overflow_y_scroll()
        .gap_2p5();

    match app.usage_tab {
        UsageModalTab::AgentQuotas => {
            if app.agent_quota_cards.is_empty() {
                body = body.child(
                    div()
                        .p_5()
                        .rounded_lg()
                        .bg(ui_tokens::card_surface_bg(&theme))
                        .border_1()
                        .border_color(theme.border)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("未检测到已安装并启用的 CLI Agent，请先在「Agent 与 CLI 工具管理」中配置。"),
                );
            } else {
                for card in &app.agent_quota_cards {
                    body = body.child(render_agent_quota_card(
                        card,
                        app.usage_refreshing_agents.contains(&card.agent_id),
                        &theme,
                        cx,
                    ));
                }
            }
        }
        UsageModalTab::LocalTokens => {
            if app.usage_loading {
                body = body.child(
                    div()
                        .p_6()
                        .rounded_lg()
                        .bg(ui_tokens::card_surface_bg(&theme))
                        .border_1()
                        .border_color(theme.border)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("正在统计本地会话 Token 消耗..."),
                );
            } else if let Some(snap) = &app.usage_snapshot {
                let metric_card =
                    |title: &'static str, value: String, sub: String, accent: Hsla| {
                        v_flex()
                            .flex_1()
                            .min_w(px(140.))
                            .p_3()
                            .gap_1()
                            .rounded_lg()
                            .bg(ui_tokens::card_surface_bg(&theme))
                            .border_1()
                            .border_color(theme.border)
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(accent)
                                    .child(value),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(sub),
                            )
                    };

                let metrics_row = h_flex()
                    .gap_2p5()
                    .child(metric_card(
                        "总消耗 Token",
                        format_tokens_human(snap.total_tokens),
                        format!("范围: {}", app.usage_range.label()),
                        theme.primary,
                    ))
                    .child(metric_card(
                        "输入 / 缓存命中",
                        format_tokens_human(snap.input_tokens),
                        format!("缓存命中: {}", format_tokens_human(snap.cached_tokens)),
                        ui_tokens::semantic_info(&theme),
                    ))
                    .child(metric_card(
                        "输出 Token",
                        format_tokens_human(snap.output_tokens),
                        "模型生成输出总量".to_string(),
                        ui_tokens::semantic_success(&theme),
                    ))
                    .child(metric_card(
                        "会话数 / 步数",
                        format!("{}", snap.total_sessions),
                        format!("交互步数: {}", snap.total_steps),
                        ui_tokens::semantic_purple(&theme),
                    ));
                body = body.child(metrics_row);

                // 按 CLI 工具汇总
                let max_prov = snap
                    .by_provider
                    .iter()
                    .map(|r| r.total_tokens)
                    .max()
                    .unwrap_or(1)
                    .max(1);
                let mut prov_box = v_flex()
                    .p_3()
                    .gap_2()
                    .rounded_lg()
                    .bg(ui_tokens::card_surface_bg(&theme))
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("按 CLI 工具汇总"),
                    );
                if snap.by_provider.is_empty() {
                    prov_box = prov_box.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("该时间与工作区范围内暂无本地 Token 用量记录"),
                    );
                } else {
                    for row in &snap.by_provider {
                        let ratio = (row.total_tokens as f32 / max_prov as f32).clamp(0.03, 1.0);
                        prov_box = prov_box.child(
                            v_flex()
                                .gap_1()
                                .child(
                                    h_flex()
                                        .justify_between()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            h_flex()
                                                .gap_2()
                                                .items_center()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(theme.foreground)
                                                        .child(row.provider_name.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child(format!(
                                                            "{} 会话 · {} 步",
                                                            row.sessions, row.steps
                                                        )),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .font_family("Menlo")
                                                .text_xs()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.foreground)
                                                .child(
                                                    if row.total_tokens == 0 && row.sessions > 0 {
                                                        format!(
                                                            "本地未记录 Token（{} 会话 · {} 步）",
                                                            row.sessions, row.steps
                                                        )
                                                    } else {
                                                        format!(
                                                            "{} (入 {} / 缓 {} / 出 {})",
                                                            format_tokens_human(row.total_tokens),
                                                            format_tokens_human(row.input_tokens),
                                                            format_tokens_human(row.cached_tokens),
                                                            format_tokens_human(row.output_tokens),
                                                        )
                                                    },
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(5.))
                                        .rounded_full()
                                        .bg(theme.border)
                                        .child(
                                            div()
                                                .h_full()
                                                .w(relative(ratio))
                                                .rounded_full()
                                                .bg(theme.primary),
                                        ),
                                ),
                        );
                    }
                }
                body = body.child(prov_box);

                // 按模型消耗排行
                let max_model = snap
                    .by_model
                    .iter()
                    .map(|r| r.total_tokens)
                    .max()
                    .unwrap_or(1)
                    .max(1);
                let mut model_box = v_flex()
                    .p_3()
                    .gap_2()
                    .rounded_lg()
                    .bg(ui_tokens::card_surface_bg(&theme))
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("按模型消耗排行"),
                    );
                if snap.by_model.is_empty() {
                    model_box = model_box.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("暂无模型维度明细"),
                    );
                } else {
                    for row in snap.by_model.iter().take(12) {
                        let ratio = (row.total_tokens as f32 / max_model as f32).clamp(0.03, 1.0);
                        model_box = model_box.child(
                            v_flex()
                                .gap_1()
                                .child(
                                    h_flex()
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
                                                    div()
                                                        .flex_shrink_0()
                                                        .px_1p5()
                                                        .py(px(1.))
                                                        .rounded(px(4.))
                                                        .bg(theme.secondary)
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child(row.provider_name.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .min_w(px(0.))
                                                        .font_family("Menlo")
                                                        .text_xs()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme.foreground)
                                                        .truncate()
                                                        .child(row.model.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child(format!("{} 次", row.calls)),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .font_family("Menlo")
                                                .text_xs()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.foreground)
                                                .child(if row.total_tokens == 0 {
                                                    format!("本地未记录 Token（{} 次）", row.calls)
                                                } else if row.input_tokens == 0
                                                    && row.cached_tokens == 0
                                                    && row.output_tokens == 0
                                                {
                                                    format!(
                                                        "{} ({} 次)",
                                                        format_tokens_human(row.total_tokens),
                                                        row.calls
                                                    )
                                                } else {
                                                    format!(
                                                        "{} (入 {} / 缓 {} / 出 {})",
                                                        format_tokens_human(row.total_tokens),
                                                        format_tokens_human(row.input_tokens),
                                                        format_tokens_human(row.cached_tokens),
                                                        format_tokens_human(row.output_tokens),
                                                    )
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(4.))
                                        .rounded_full()
                                        .bg(theme.border)
                                        .child(
                                            div()
                                                .h_full()
                                                .w(relative(ratio))
                                                .rounded_full()
                                                .bg(ui_tokens::semantic_info(&theme)),
                                        ),
                                ),
                        );
                    }
                }
                body = body.child(model_box);
            } else {
                body = body.child(
                    div()
                        .p_4()
                        .rounded_lg()
                        .bg(ui_tokens::card_surface_bg(&theme))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("请点击右上角「刷新统计」扫描本地会话 Token 消耗"),
                );
            }
        }
    }

    let filter_bar = match app.usage_tab {
        UsageModalTab::AgentQuotas => h_flex()
            .justify_between()
            .items_center()
            .gap_2()
            .child(tab_pills)
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("点击任意 Agent 卡片按需查询该工具原生套餐余量"),
            ),
        UsageModalTab::LocalTokens => h_flex()
            .justify_between()
            .items_center()
            .gap_2()
            .child(tab_pills)
            .child(
                h_flex().gap_2().items_center().child(range_pills).child(
                    Button::new("usage-scope-toggle")
                        .secondary()
                        .with_size(Size::XSmall)
                        .label(if app.usage_only_current_ws {
                            "仅当前工作区"
                        } else {
                            "全部工作区"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.usage_only_current_ws = !this.usage_only_current_ws;
                            this.refresh_usage_snapshot(cx);
                        })),
                ),
            ),
    };

    v_flex()
        .id("modal-usage-card")
        .relative()
        .occlude()
        .w(px(w))
        .h(px(h))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_3()
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("AI 用量与套餐余量"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(scanned_note),
                        ),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .when(app.usage_tab == UsageModalTab::LocalTokens, |el| {
                            el.child(
                                Button::new("usage-refresh-btn")
                                    .secondary()
                                    .with_size(Size::XSmall)
                                    .disabled(app.usage_loading)
                                    .icon(LucideIcon::RefreshCw)
                                    .label(if app.usage_loading {
                                        "统计中..."
                                    } else {
                                        "刷新统计"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.refresh_usage_snapshot(cx);
                                    })),
                            )
                        })
                        .child(
                            Button::new("usage-close-btn")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::X)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_usage_modal = false;
                                    cx.notify();
                                })),
                        ),
                ),
        )
        .child(filter_bar)
        .child(body)
        .child(render_box_resize_grip(
            "usage",
            (820.0, 600.0),
            (580.0, 420.0),
            &theme,
            cx,
        ))
        .into_any_element()
}

fn render_agent_quota_card(
    card: &AgentQuotaCard,
    is_refreshing: bool,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let (agent_icon, agent_color) = ui_tokens::provider_icon_and_color(&card.agent_id, theme);
    let aid_click = card.agent_id.clone();
    let aname_click = card.agent_name.clone();

    let mut header_left = h_flex()
        .flex_1()
        .min_w(px(0.))
        .gap_1p5()
        .items_center()
        .flex_wrap()
        .child(
            div()
                .w(px(22.))
                .h(px(22.))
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
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(card.agent_name.clone()),
        )
        .child(
            div()
                .px_1p5()
                .py(px(1.))
                .rounded(px(4.))
                .bg(theme.primary.opacity(0.12))
                .text_xs()
                .text_color(theme.primary)
                .child("已启用 Agent"),
        );

    if let Some(plan) = &card.plan_label {
        let purple = ui_tokens::semantic_purple(theme);
        header_left = header_left.child(
            div()
                .px_1p5()
                .py(px(1.))
                .rounded(px(4.))
                .bg(purple.opacity(0.14))
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(purple)
                .child(plan.clone()),
        );
    }

    let mut header_right = h_flex().flex_shrink_0().gap_1p5().items_center();
    if let Some(bal) = &card.balance_label {
        let ok_color = ui_tokens::semantic_success(theme);
        header_right = header_right.child(
            div()
                .px_2()
                .py(px(2.))
                .rounded(px(5.))
                .bg(ok_color.opacity(0.14))
                .font_family("Menlo")
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ok_color)
                .child(bal.clone()),
        );
    }
    if let Some(resets) = card.reset_cards
        && resets > 0
    {
        let info_color = ui_tokens::semantic_info(theme);
        header_right = header_right.child(
            div()
                .px_1p5()
                .py(px(2.))
                .rounded(px(5.))
                .bg(info_color.opacity(0.14))
                .text_xs()
                .text_color(info_color)
                .child(format!("{resets} 次重置券")),
        );
    }
    {
        let aid_btn = card.agent_id.clone();
        let aname_btn = card.agent_name.clone();
        let btn_label = if is_refreshing {
            "查询中..."
        } else if card.queried {
            "刷新信息"
        } else {
            "点击查询"
        };
        header_right = header_right.child(
            Button::new(SharedString::from(format!(
                "quota-refresh-{}",
                card.agent_id
            )))
            .secondary()
            .with_size(Size::XSmall)
            .disabled(is_refreshing)
            .icon(LucideIcon::RefreshCw)
            .label(btn_label)
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.refresh_single_quota_card(aid_btn.clone(), aname_btn.clone(), cx);
            })),
        );
    }

    let mut root = v_flex()
        .id(SharedString::from(format!("quota-card-{}", card.agent_id)))
        .p_3()
        .gap_2()
        .rounded_lg()
        .cursor_pointer()
        .bg(ui_tokens::card_surface_bg(theme))
        .border_1()
        .border_color(if is_refreshing {
            theme.primary
        } else {
            theme.border
        })
        .hover(|s| {
            s.border_color(theme.primary.opacity(0.65))
                .bg(theme.accent.opacity(0.35))
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.refresh_single_quota_card(aid_click.clone(), aname_click.clone(), cx);
        }))
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(header_left)
                .child(header_right),
        );

    let mut sub_parts = Vec::new();
    if let Some(u) = &card.user_label {
        sub_parts.push(format!("账号: {u}"));
    }
    if let Some(r) = &card.route_label {
        sub_parts.push(format!("当前模型/路由: {r}"));
    }
    if !sub_parts.is_empty() {
        root = root.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .truncate()
                .child(sub_parts.join("  ·  ")),
        );
    }

    if !card.windows.is_empty() {
        let mut sorted = card.windows.clone();
        sorted.sort_by_key(|w| w.is_aside);
        let mut win_col = v_flex().gap_1p5();
        for w in &sorted {
            let rem_color = if w.remaining_percent >= 50.0 {
                ui_tokens::semantic_success(theme)
            } else if w.remaining_percent >= 20.0 {
                ui_tokens::semantic_warning(theme)
            } else {
                ui_tokens::semantic_danger(theme)
            };
            let ratio = (w.remaining_percent as f32 / 100.0).clamp(0.0, 1.0);
            let left_label = match &w.display {
                Some(d) => format!("{} ({d})", w.name),
                None => w.name.clone(),
            };
            let mut right_str = format!(
                "剩余 {:.0}% · 已用 {:.0}%",
                w.remaining_percent, w.used_percent
            );
            if let Some(rst) = &w.resets_at_label {
                right_str.push_str(&format!(" · {rst}"));
            }

            win_col = win_col.child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if w.is_aside {
                                        theme.muted_foreground
                                    } else {
                                        theme.foreground
                                    })
                                    .child(left_label),
                            )
                            .child(
                                div()
                                    .font_family("Menlo")
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rem_color)
                                    .child(right_str),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(6.))
                            .rounded_full()
                            .bg(theme.border)
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(ratio))
                                    .rounded_full()
                                    .bg(rem_color),
                            ),
                    ),
            );
        }
        root = root.child(win_col);
    }

    if let Some(note) = &card.note {
        let note_color = if card.is_error {
            ui_tokens::semantic_danger(theme)
        } else {
            theme.muted_foreground
        };
        root = root.child(
            div()
                .px_2()
                .py_1()
                .rounded_sm()
                .bg(if card.is_error {
                    ui_tokens::banner_danger_bg(theme)
                } else {
                    theme.background
                })
                .text_xs()
                .text_color(note_color)
                .child(note.clone()),
        );
    }

    root.into_any_element()
}

/// 左侧边栏删除会话二次确认弹窗（支持单条删除与批量多选删除）
fn render_rail_delete_session_modal(
    app: &mut ArbiterApp,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let targets = app.pending_rail_delete_sessions.clone();
    if targets.is_empty() {
        return div().into_any_element();
    }
    let danger = ui_tokens::semantic_danger(&theme);
    let is_batch = targets.len() > 1;
    let title_text = if is_batch {
        format!("确认批量删除 {} 个会话？", targets.len())
    } else {
        "确认删除会话？".to_string()
    };

    let mut preview_box = v_flex()
        .p_3()
        .gap_1p5()
        .rounded_md()
        .bg(ui_tokens::card_surface_bg(&theme))
        .border_1()
        .border_color(theme.border);

    if is_batch {
        for item in targets.iter().take(8) {
            preview_box = preview_box.child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_1()
                            .rounded(px(4.))
                            .bg(theme.secondary)
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(item.provider_name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(theme.foreground)
                            .truncate()
                            .child(item.title.clone()),
                    ),
            );
        }
        if targets.len() > 8 {
            preview_box = preview_box.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("... 以及另外 {} 个已选会话", targets.len() - 8)),
            );
        }
    } else {
        let entry = &targets[0];
        let sid_preview = entry
            .session_id
            .as_deref()
            .map(|s| format!("会话 ID: {s}"))
            .unwrap_or_else(|| "尚未落盘底层会话 ID（仅关闭当前运行终端）".to_string());
        preview_box = preview_box
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .truncate()
                    .child(format!("{} · {}", entry.provider_name, entry.title)),
            )
            .child(
                div()
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(sid_preview),
            );
    }

    v_flex()
        .id("modal-rail-delete-session-card")
        .relative()
        .occlude()
        .w(px(460.))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(danger.opacity(0.4))
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::TriangleAlert)
                                .size(px(16.))
                                .text_color(danger),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(title_text),
                        ),
                )
                .child(
                    Button::new("modal-rail-del-close")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pending_rail_delete_sessions.clear();
                            cx.notify();
                        })),
                ),
        )
        .child(preview_box)
        .child(
            div().text_xs().text_color(theme.muted_foreground).child(
                "此操作将关闭关联的运行终端，并从本工作空间及底层 CLI 历史中删除对应会话记录。",
            ),
        )
        .child(
            h_flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("modal-rail-del-cancel")
                        .ghost()
                        .with_size(Size::Small)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pending_rail_delete_sessions.clear();
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("modal-rail-del-confirm")
                        .danger()
                        .with_size(Size::Small)
                        .icon(LucideIcon::Trash)
                        .label(if is_batch {
                            format!("确认删除 ({})", targets.len())
                        } else {
                            "确认删除".to_string()
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.confirm_delete_rail_sessions(window, cx);
                        })),
                ),
        )
        .into_any_element()
}

/// 工作区文件 / 软链接 / 目录删除二次确认弹窗（优先移入系统废纸篓，失败时允许用户显式确认改为永久删除）
fn render_delete_fs_target_modal(
    app: &mut ArbiterApp,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let Some(target) = app.pending_delete_fs_target.clone() else {
        return div().into_any_element();
    };
    let danger = ui_tokens::semantic_danger(&theme);
    let kind_label = if target.is_symlink {
        "软链接"
    } else if target.is_dir {
        "目录"
    } else {
        "文件"
    };
    let is_fallback = target.trash_failed_err.is_some();
    let title_text = if is_fallback {
        format!("移入废纸篓失败，是否永久删除{kind_label}？")
    } else {
        format!("确认删除{kind_label}？")
    };

    let mut preview_box = v_flex()
        .p_3()
        .gap_2()
        .rounded_md()
        .bg(ui_tokens::card_surface_bg(&theme))
        .border_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .flex_shrink_0()
                        .px_1p5()
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(theme.secondary)
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(kind_label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .font_family("Menlo")
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .truncate()
                        .child(target.rel_display.clone()),
                ),
        );

    if target.is_dir {
        let count_text = if target.child_count >= 2000 {
            "2000+".to_string()
        } else {
            target.child_count.to_string()
        };
        preview_box = preview_box.child(
            h_flex()
                .gap_1p5()
                .items_center()
                .child(
                    Icon::new(LucideIcon::Folder)
                        .size(px(12.))
                        .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("目录内共包含 {count_text} 个子项（含嵌套文件与子目录）")),
                ),
        );
    }

    if target.is_symlink {
        preview_box = preview_box.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("仅移除符号链接本身，不会递归删除其指向的目标文件或目录。"),
        );
    }

    if !target.dirty_open_tabs.is_empty() {
        let mut dirty_box = v_flex()
            .p_2p5()
            .gap_1()
            .rounded_md()
            .bg(tokens.danger.bg)
            .border_1()
            .border_color(tokens.danger.border)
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
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(danger)
                            .child(format!(
                                "以下 {} 个打开文件存在未保存修改，删除后将直接丢弃改动：",
                                target.dirty_open_tabs.len()
                            )),
                    ),
            );
        for p in target.dirty_open_tabs.iter().take(6) {
            let name = p
                .file_name()
                .and_then(|s| s.to_str())
                .map(str::to_string)
                .unwrap_or_else(|| p.display().to_string());
            dirty_box = dirty_box.child(
                div()
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(danger)
                    .truncate()
                    .child(format!("• {name} ({})", p.display())),
            );
        }
        if target.dirty_open_tabs.len() > 6 {
            dirty_box = dirty_box.child(
                div()
                    .text_xs()
                    .text_color(danger)
                    .child(format!("... 以及另外 {} 个未保存文件", target.dirty_open_tabs.len() - 6)),
            );
        }
        preview_box = preview_box.child(dirty_box);
    }

    if let Some(err) = target.trash_failed_err.clone() {
        preview_box = preview_box.child(
            v_flex()
                .p_2p5()
                .gap_1()
                .rounded_md()
                .bg(tokens.danger.bg)
                .border_1()
                .border_color(tokens.danger.border)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(danger)
                        .child(format!("移入废纸篓失败：{err}")),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(danger)
                        .child("若点击「改为永久删除」，将直接从磁盘物理移除且不可恢复。"),
                ),
        );
    }

    v_flex()
        .id("modal-delete-fs-target-card")
        .relative()
        .occlude()
        .w(px(500.))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(danger.opacity(0.45))
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::TriangleAlert)
                                .size(px(16.))
                                .text_color(danger),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(title_text),
                        ),
                )
                .child(
                    Button::new("modal-delete-fs-close")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pending_delete_fs_target = None;
                            cx.notify();
                        })),
                ),
        )
        .child(preview_box)
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if is_fallback {
                    "注意：永久删除不会经过系统废纸篓，并会立即关闭关联编辑器标签。"
                } else {
                    "此操作将优先移入系统废纸篓，并自动关闭关联的编辑器标签与清理树展开状态。"
                }),
        )
        .child(
            h_flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("modal-delete-fs-cancel")
                        .ghost()
                        .with_size(Size::Small)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pending_delete_fs_target = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("modal-delete-fs-confirm")
                        .danger()
                        .with_size(Size::Small)
                        .icon(LucideIcon::Trash)
                        .label(if is_fallback {
                            "改为永久删除"
                        } else {
                            "移入废纸篓"
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.confirm_delete_workspace_path(is_fallback, window, cx);
                        })),
                ),
        )
        .into_any_element()
}

fn render_unsaved_exit_modal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let unsaved = app.collect_all_unsaved_files(cx);
    let any_busy_term = app.hub.any_busy();
    let is_relaunch = matches!(
        app.pending_exit_intent,
        Some(PendingExitIntent::UpdateRelaunch { .. })
    );
    let pty_host_active = app.hub.is_pty_host_active();
    let warn = ui_tokens::semantic_warning(&theme);
    let danger = ui_tokens::semantic_danger(&theme);

    let mut list_box = v_flex()
        .id("unsaved-exit-list")
        .max_h(px(200.))
        .overflow_y_scroll()
        .p_2()
        .gap_1()
        .rounded_md()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border);
    for p in &unsaved {
        let (rn, rel) = app.workspace_relative_path(p);
        let disp = if rn == "workspace" {
            p.display().to_string()
        } else {
            format!("{rn}/{rel}")
        };
        list_box = list_box.child(
            h_flex()
                .gap_1p5()
                .items_center()
                .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(warn))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.foreground)
                        .truncate()
                        .child(disp),
                ),
        );
    }

    let title_text = if is_relaunch {
        "重启更新前存在未保存的文件修改"
    } else {
        "退出前存在未保存的文件修改"
    };
    let desc_text = if is_relaunch {
        format!(
            "以下 {} 个文件仍有未保存到磁盘的修改，是否在重启更新前保存？",
            unsaved.len()
        )
    } else {
        format!(
            "以下 {} 个文件仍有未保存到磁盘的修改，是否在退出前保存？",
            unsaved.len()
        )
    };
    let busy_hint_text = if is_relaunch {
        if pty_host_active {
            "提示：当前同时有运行中或等待审批的 CLI 终端，重启后后台无损保活并自动续接。"
        } else {
            "提示：PTY Host 未启用，当前为本地直连模式，继续重启更新将终止运行中的 CLI 终端。"
        }
    } else {
        "提示：当前同时有运行中或等待审批的 CLI 终端，确认文件处理后下一步将确认终端处理方式。"
    };
    let discard_label = if is_relaunch {
        "不保存直接重启更新"
    } else {
        "不保存直接退出"
    };
    let save_label = if is_relaunch {
        "保存全部并重启更新"
    } else {
        "保存全部并退出"
    };

    v_flex()
        .id("modal-unsaved-exit-card")
        .relative()
        .occlude()
        .w(px(520.))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(warn.opacity(0.45))
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    Icon::new(LucideIcon::TriangleAlert)
                        .size(px(18.))
                        .text_color(warn),
                )
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(title_text),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(desc_text),
        )
        .child(list_box)
        .when(any_busy_term, |el| {
            el.child(
                div()
                    .px_2p5()
                    .py_1p5()
                    .rounded_md()
                    .bg(ui_tokens::banner_warning_bg(&theme))
                    .text_xs()
                    .text_color(warn)
                    .child(busy_hint_text),
            )
        })
        .child(
            h_flex()
                .pt_1()
                .gap_2()
                .justify_end()
                .child(
                    Button::new("unsaved-exit-cancel")
                        .ghost()
                        .with_size(Size::Small)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_pending_exit();
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("unsaved-exit-discard")
                        .danger()
                        .with_size(Size::Small)
                        .label(discard_label)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.unsaved_exit_resolved = true;
                            this.show_unsaved_exit_modal = false;
                            this.continue_pending_exit(cx);
                        })),
                )
                .child(
                    Button::new("unsaved-exit-save-quit")
                        .primary()
                        .with_size(Size::Small)
                        .icon(LucideIcon::SaveAll)
                        .label(save_label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            match this.save_every_unsaved_file_across_workspaces(cx) {
                                Ok(_) => {
                                    this.unsaved_exit_resolved = true;
                                    this.show_unsaved_exit_modal = false;
                                    this.continue_pending_exit(cx);
                                }
                                Err(err) => {
                                    this.cancel_pending_exit();
                                    this.set_notice(
                                        true,
                                        format!(
                                            "保存失败，已取消{}: {err}",
                                            if is_relaunch { "重启更新" } else { "退出" }
                                        ),
                                        cx,
                                    );
                                }
                            }
                        })),
                ),
        )
        .when(false, |el| el.border_color(danger))
        .into_any_element()
}

/// 手动退出存在运行中或待审批终端时的二选一确认弹窗
fn render_busy_exit_modal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let busy_items = app.hub.busy_terminals_summary();
    let pty_host_active = app.hub.is_pty_host_active();
    let warn = ui_tokens::semantic_warning(&theme);

    let mut list_box = v_flex()
        .id("busy-exit-list")
        .max_h(px(240.))
        .overflow_y_scroll()
        .p_2()
        .gap_1p5()
        .rounded_md()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border);

    for item in &busy_items {
        let state_color = ui_tokens::agent_state_color(item.state, &theme);
        let state_label = match item.state {
            AgentState::WaitingApproval => "待审批",
            AgentState::Busy => "运行中",
            AgentState::Starting => "启动中",
            AgentState::Idle => "空闲",
            AgentState::Exited => "已退出",
        };
        list_box = list_box.child(
            h_flex()
                .gap_2()
                .items_center()
                .justify_between()
                .px_2()
                .py_1()
                .rounded_sm()
                .bg(theme.popover)
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_1p5()
                        .items_center()
                        .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(state_color))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(item.workspace_name.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .text_color(theme.foreground)
                                .truncate()
                                .child(item.display_title.clone()),
                        )
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("@{}", item.agent_name)),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(4.))
                        .bg(state_color.opacity(0.14))
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(state_color)
                        .child(state_label),
                ),
        );
    }

    v_flex()
        .id("modal-busy-exit-card")
        .relative()
        .occlude()
        .w(px(560.))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(warn.opacity(0.45))
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    Icon::new(LucideIcon::TriangleAlert)
                        .size(px(18.))
                        .text_color(warn),
                )
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("存在运行中或待审批的 CLI 终端"),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!(
                    "以下 {} 个跨工作区终端仍在执行任务或等待审批，请选择退出时的处理方式：",
                    busy_items.len()
                )),
        )
        .child(list_box)
        .when(!pty_host_active, |el| {
            el.child(
                div()
                    .px_2p5()
                    .py_1p5()
                    .rounded_md()
                    .bg(ui_tokens::banner_warning_bg(&theme))
                    .text_xs()
                    .text_color(warn)
                    .child("提示：PTY Host 未启用，当前为本地直连模式，无法后台保活，仅可终止全部终端并退出。"),
            )
        })
        .child(
            h_flex()
                .pt_1()
                .gap_2()
                .justify_end()
                .child(
                    Button::new("busy-exit-cancel")
                        .ghost()
                        .with_size(Size::Small)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_pending_exit();
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("busy-exit-kill-all")
                        .danger()
                        .with_size(Size::Small)
                        .label("终止全部终端并退出")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirmed_exit_policy = Some(ExitTerminalPolicy::KillAll);
                            this.show_busy_exit_modal = false;
                            this.continue_pending_exit(cx);
                        })),
                )
                .child(
                    Button::new("busy-exit-keep-alive")
                        .primary()
                        .with_size(Size::Small)
                        .disabled(!pty_host_active)
                        .label("后台保活（下次打开续接）")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if !this.hub.is_pty_host_active() {
                                return;
                            }
                            this.confirmed_exit_policy = Some(ExitTerminalPolicy::KeepAliveDetach);
                            this.show_busy_exit_modal = false;
                            this.continue_pending_exit(cx);
                        })),
                ),
        )
        .into_any_element()
}

fn is_image_attachment(path: &std::path::Path) -> bool {
    is_image_preview_file(path)
        || matches!(
            path.extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .as_deref(),
            Some("tiff" | "tif" | "heic" | "heif")
        )
}

fn same_modal_path(a: &std::path::Path, b: &std::path::Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn render_rich_brief_editor(
    prefix: &'static str,
    target: RichBriefTarget,
    editor: &Entity<EditorState>,
    attachments: &[PathBuf],
    view_mode: DiscoveryEditorViewMode,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> Div {
    let body_text = editor.read(cx).value().to_string();
    let preview_md = compose_brief_with_attachments(&body_text, attachments);
    let preview_empty = preview_md.trim().is_empty();

    let set_view_mode = move |this: &mut ArbiterApp,
                              mode: DiscoveryEditorViewMode,
                              focus: bool,
                              window: &mut Window,
                              cx: &mut Context<ArbiterApp>| {
        let (view_mode_slot, input) = match target {
            RichBriefTarget::Discovery => (
                &mut this.board_discovery_view_mode,
                this.board_discovery_input.clone(),
            ),
            RichBriefTarget::Amend => (&mut this.amend_modal_view_mode, this.amend_modal_input.clone()),
            RichBriefTarget::Bug => (&mut this.bug_modal_view_mode, this.bug_modal_input.clone()),
        };
        *view_mode_slot = mode;
        if focus {
            input.update(cx, |i, cx| i.focus_handle(cx).focus(window, cx));
        }
        cx.notify();
    };

    let mode_bar = ui_tokens::segmented_bar(theme)
        .child(
            ui_tokens::segmented_item(
                SharedString::from(format!("{prefix}-tab-edit")),
                "编辑",
                view_mode == DiscoveryEditorViewMode::Edit,
                theme,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                set_view_mode(this, DiscoveryEditorViewMode::Edit, true, window, cx);
            })),
        )
        .child(
            ui_tokens::segmented_item(
                SharedString::from(format!("{prefix}-tab-split")),
                "分屏",
                view_mode == DiscoveryEditorViewMode::Split,
                theme,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                set_view_mode(this, DiscoveryEditorViewMode::Split, true, window, cx);
            })),
        )
        .child(
            ui_tokens::segmented_item(
                SharedString::from(format!("{prefix}-tab-preview")),
                "预览",
                view_mode == DiscoveryEditorViewMode::Preview,
                theme,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                set_view_mode(this, DiscoveryEditorViewMode::Preview, false, window, cx);
            })),
        );

    let submit_shortcut_hint = if cfg!(target_os = "macos") {
        "⌘+Enter 提交"
    } else {
        "Ctrl+Enter 提交"
    };

    let toolbar = h_flex()
        .flex_shrink_0()
        .justify_between()
        .items_center()
        .gap_2()
        .child(mode_bar)
        .child(
            h_flex()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(submit_shortcut_hint),
                )
                .child(
                    Button::new(SharedString::from(format!("{prefix}-clear-draft")))
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::RotateCcw)
                        .label("清空草稿")
                        .tooltip("清空当前编辑器正文、附件并回收未提交临时草稿目录")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            match target {
                                RichBriefTarget::Discovery => this.clear_discovery_draft(window, cx),
                                RichBriefTarget::Amend => this.clear_amend_draft(window, cx),
                                RichBriefTarget::Bug => this.clear_bug_draft(window, cx),
                            }
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("{prefix}-add-files")))
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::FolderOpen)
                        .label("添加文件")
                        .tooltip("选择本地参考文件或目录（复制到当前草稿目录并插入 Markdown 引用）")
                        .on_click(cx.listener(move |_, _, window, cx| {
                            let rx = cx.prompt_for_paths(PathPromptOptions {
                                files: true,
                                directories: true,
                                multiple: true,
                                prompt: Some("选择参考文件或目录".into()),
                            });
                            let wh = window.window_handle();
                            cx.spawn(async move |this, cx| {
                                let Ok(Ok(Some(paths))) = rx.await else {
                                    return;
                                };
                                let _ = wh.update(cx, |_, window, cx| {
                                    let _ = this.update(cx, |app, cx| {
                                        let mut added_refs: Vec<(PathBuf, bool)> = Vec::new();
                                        for p in paths {
                                            if p.as_os_str().is_empty() {
                                                continue;
                                            }
                                            match app.copy_or_link_brief_attachment(target, &p) {
                                                Ok((saved_path, _)) => {
                                                    let is_img = is_image_preview_file(&saved_path);
                                                    added_refs.push((saved_path, is_img));
                                                }
                                                Err(e) => {
                                                    app.set_notice(
                                                        true,
                                                        format!("添加参考文件失败: {e}"),
                                                        cx,
                                                    );
                                                }
                                            }
                                        }
                                        if !added_refs.is_empty() {
                                            let count = added_refs.len();
                                            app.insert_brief_markdown_refs(
                                                target,
                                                &added_refs,
                                                window,
                                                cx,
                                            );
                                            app.set_notice(
                                                false,
                                                format!("已插入 {count} 个参考文件引用"),
                                                cx,
                                            );
                                        }
                                    });
                                });
                            })
                            .detach();
                        })),
                ),
        );

    let app_weak_paste = cx.weak_entity();
    let editor_pane = div()
        .size_full()
        .overflow_hidden()
        .child(
            Editor::new(editor)
                .h(gpui::relative(1.0))
                .small()
                .on_paste(move |item, window, cx| {
                    if let Some(ent) = app_weak_paste.upgrade() {
                        ent.update(cx, |this, cx| {
                            this.record_brief_editor_paste_event();
                            this.handle_brief_clipboard_paste(target, item, window, cx)
                        })
                    } else {
                        false
                    }
                }),
        );

    let preview_pane = div()
        .size_full()
        .overflow_hidden()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .px_3()
        .py_2()
        .child(if preview_empty {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("暂无可预览内容，请先输入 Markdown 内容或添加参考附件")
                .into_any_element()
        } else {
            TextView::markdown(
                SharedString::from(format!("{prefix}-md-preview")),
                preview_md,
            )
            .plugin(FrontmatterPlugin)
            .plugin(crate::mermaid_plugin::MermaidPlugin::new(
                theme.mode.is_dark(),
            ))
            .scrollable(true)
            .selectable(true)
            .image_source(|uri| resolve_markdown_image_source(uri.as_ref(), None))
            .size_full()
            .into_any_element()
        });

    let editor_box = div()
        .flex_1()
        .min_h(px(120.))
        .w_full()
        .overflow_hidden()
        .child(match view_mode {
            DiscoveryEditorViewMode::Edit => editor_pane.into_any_element(),
            DiscoveryEditorViewMode::Preview => preview_pane.into_any_element(),
            DiscoveryEditorViewMode::Split => h_resizable(SharedString::from(format!(
                "{prefix}-editor-split"
            )))
            .child(
                resizable_panel()
                    .size_range(px(160.)..Pixels::MAX)
                    .child(editor_pane),
            )
            .child(
                resizable_panel()
                    .size_range(px(160.)..Pixels::MAX)
                    .child(preview_pane),
            )
            .into_any_element(),
        });

    let mut att_row = h_flex().flex_wrap().items_center().gap_1p5();
    if attachments.is_empty() {
        let paste_hint = if cfg!(target_os = "macos") {
            "支持 Markdown 语法高亮、软换行、拖拽文件或直接 ⌘V 粘贴截图/文件"
        } else {
            "支持 Markdown 语法高亮、软换行、拖拽文件或直接 Ctrl+V 粘贴截图/文件"
        };
        att_row = att_row.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(paste_hint),
        );
    } else {
        for (idx, path) in attachments.iter().enumerate() {
            let file_name = path
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| path.display().to_string());
            let full_path = path.display().to_string();
            let can_thumb = is_image_preview_file(path) && path.is_file();
            let preview_path = path.clone();
            let leading: AnyElement = if can_thumb {
                img(ImageSource::from(path.clone()))
                    .id(SharedString::from(format!("{prefix}-att-thumb-{idx}")))
                    .w(px(18.))
                    .h(px(18.))
                    .flex_shrink_0()
                    .rounded(px(3.))
                    .object_fit(ObjectFit::Cover)
                    .into_any_element()
            } else {
                let icon = if path.is_dir() {
                    LucideIcon::Folder
                } else if is_image_attachment(path) {
                    LucideIcon::Eye
                } else {
                    LucideIcon::FileCode
                };
                Icon::new(icon)
                    .size(px(12.))
                    .text_color(theme.primary)
                    .into_any_element()
            };
            let label_btn = h_flex()
                .id(SharedString::from(format!("{prefix}-att-open-{idx}")))
                .items_center()
                .gap_1()
                .min_w(px(0.))
                .when(can_thumb, |el| {
                    el.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                        this.attachment_image_preview = Some(preview_path.clone());
                        cx.notify();
                    }))
                })
                .child(leading)
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.foreground)
                        .max_w(px(220.))
                        .truncate()
                        .child(file_name),
                );
            att_row = att_row.child(
                h_flex()
                    .id(SharedString::from(format!("{prefix}-att-{idx}")))
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py(px(2.))
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .tooltip(move |window, cx| {
                        let tip = if can_thumb {
                            format!("{full_path}\n（点击缩略图预览大图）")
                        } else {
                            full_path.clone()
                        };
                        Tooltip::new(tip).build(window, cx)
                    })
                    .child(label_btn)
                    .child(
                        Button::new(SharedString::from(format!("{prefix}-att-rm-{idx}")))
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::X)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove_modal_attachment(target, idx, window, cx);
                            })),
                    ),
            );
        }
        att_row = att_row.child(
            Button::new(SharedString::from(format!("{prefix}-att-clear")))
                .ghost()
                .with_size(Size::XSmall)
                .label("清空附件")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.clear_modal_attachments(target, window, cx);
                })),
        );
    }

    let att_scroll = div()
        .id(SharedString::from(format!("{prefix}-att-scroll")))
        .flex_shrink_0()
        .max_h(px(72.))
        .overflow_y_scroll()
        .child(att_row);

    v_flex()
        .flex_1()
        .min_h(px(160.))
        .overflow_hidden()
        .gap_2()
        .child(toolbar)
        .child(editor_box)
        .child(att_scroll)
}

/// 统一「+ 新建需求」弹窗（支持只读孵化与直接建变更无缝切换，并直出当前工作区孵化历史、拍板生成需求与一键转正）
fn render_new_req_modal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let (w, h) = app.box_size("new-req", 940.0, 590.0);
    let is_direct = app.new_req_mode == NewRequirementMode::DirectChange;
    let is_quick = app.board_quick_mode == FlowMode::Quick;
    let target_ctx = app.new_req_modal_target.clone();
    let target_ws_id = target_ctx
        .as_ref()
        .map(|t| t.workspace_id)
        .or(app.active_workspace_id);
    let target_ws_name = target_ctx
        .as_ref()
        .map(|t| t.workspace_name.clone())
        .or_else(|| app.active_workspace().map(|w| w.name))
        .unwrap_or_else(|| "未命名工作区".to_string());

    let desc_text = app.board_discovery_input.read(cx).value().trim().to_string();
    let slug_text = app.board_quick_slug_input.read(cx).value().trim().to_string();
    let effective_slug = if !slug_text.is_empty() {
        Some(slug_text.clone())
    } else if !desc_text.is_empty() {
        Some(arbiter_plugin::suggest_change_slug(&desc_text))
    } else {
        app.board_discovery_attachments
            .first()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .map(arbiter_plugin::suggest_change_slug)
    };

    let spec_roots = app.list_available_spec_roots_for_new_req();
    let selected_spec_root = app.resolve_selected_new_req_spec_root();
    let spec_root_label = selected_spec_root
        .as_ref()
        .map(|sel| {
            if let Some((lbl, _)) = spec_roots.iter().find(|(_, p)| same_modal_path(p, sel)) {
                lbl.clone()
            } else {
                let name = sel
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("自定义目录");
                format!("{name} [自定义]")
            }
        })
        .unwrap_or_else(|| "选择需求存放路径".to_string());
    let spec_root_tooltip = selected_spec_root
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "未检测到可用 OpenSpec 根目录".to_string());
    let target_badge_label = if is_direct {
        match effective_slug.as_deref() {
            Some(slug) if !slug.is_empty() => {
                format!("目标工作区：{target_ws_name} · 新建变更：{slug}")
            }
            _ => format!("目标工作区：{target_ws_name} · 规范目录：{spec_root_label}"),
        }
    } else {
        format!("目标工作区：{target_ws_name} · 规范目录：{spec_root_label}")
    };
    let target_badge_tip = {
        let mut parts = vec![format!("规范根目录: {spec_root_tooltip}")];
        if let Some(slug) = target_ctx
            .as_ref()
            .and_then(|t| t.change_slug.as_deref())
            .filter(|s| !s.is_empty())
        {
            parts.push(format!("当前工作区活跃变更: {slug}"));
        }
        parts.join("\n")
    };

    let auto_hub_preview = if is_direct
        && app.active_workspace().is_some_and(|w| w.worktree_spec().is_none())
        && let Some(proj) = app.active_project()
        && let Some(hub_cfg) = proj.spec_hub.as_ref()
        && hub_cfg.mode == SpecHubMode::BranchPr
        && (hub_cfg.repo_name.is_some() || hub_cfg.path.join(".git").exists())
        && selected_spec_root
            .as_ref()
            .is_some_and(|sr| same_modal_path(sr, &hub_cfg.path))
    {
        let hub_name = hub_cfg
            .repo_name
            .clone()
            .or_else(|| {
                hub_cfg
                    .path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "spec-hub".to_string());
        let slug_for_branch = effective_slug.as_deref().unwrap_or("{slug}");
        let branch = proj
            .branch_naming
            .resolve_branch_name(slug_for_branch, None, &hub_name, true);
        Some((hub_name, branch))
    } else {
        None
    };

    let mut preview_parts: Vec<String> = Vec::new();
    if is_direct
        && slug_text.is_empty()
        && let Some(es) = &effective_slug
    {
        preview_parts.push(format!("自动标识: {es}"));
    }
    if let Some((hub_name, branch)) = auto_hub_preview {
        preview_parts.push(format!(
            "将自动创建隔离 Worktree 并拉取 {hub_name} 分支: {branch}"
        ));
    }
    let preview_line = (!preview_parts.is_empty()).then(|| preview_parts.join("  ·  "));

    let history = app.active_discovery_history().to_vec();
    let selected_id = app.board_discovery_selected_id.clone();
    let promoting_id = app.promoting_discovery_id.clone();
    let confirming_del_id = app.confirming_delete_discovery_id.clone();
    let confirming_clear_all = app.confirming_clear_discovery_history;

    let mut history_list = v_flex()
        .id("modal-new-req-history-scroll")
        .flex_1()
        .min_h(px(120.))
        .overflow_y_scroll()
        .p_2()
        .gap_2();
    if history.is_empty() {
        history_list = history_list.child(
            v_flex()
                .flex_1()
                .py_8()
                .px_3()
                .gap_1()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(LucideIcon::Compass)
                        .size(px(18.))
                        .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("当前工作区暂无孵化历史"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(tokens.text_muted)
                        .child("发起只读孵化后将在此保留记录，支持拍板生成需求或一键转正"),
                ),
        );
    } else {
        for (hi, rec) in history.iter().enumerate() {
            let rid_load = rec.id.clone();
            let rid_promote = rec.id.clone();
            let rid_del_ask = rec.id.clone();
            let rid_del_confirm = rec.id.clone();
            let is_selected = selected_id.as_deref() == Some(rec.id.as_str());
            let is_promoting = promoting_id.as_deref() == Some(rec.id.as_str());
            let is_confirming_del = confirming_del_id.as_deref() == Some(rec.id.as_str());
            let is_promoted =
                rec.promoted_change.is_some() || rec.status == "promoted";
            let is_ready = !is_promoted && rec.status == "ready";
            let title_text = rec
                .final_title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if rec.title.trim().is_empty() {
                        "未命名需求".to_string()
                    } else {
                        rec.title.clone()
                    }
                });
            let compact_body = rec
                .final_summary
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&rec.body)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let preview_snip: String = if !compact_body.is_empty() {
                let take_n: String = compact_body.chars().take(72).collect();
                if compact_body.chars().count() > 72 {
                    format!("{take_n}…")
                } else {
                    take_n
                }
            } else if !rec.attachments.is_empty() {
                format!("含 {} 个附件", rec.attachments.len())
            } else {
                "（无正文摘要）".to_string()
            };
            let rel_time = format_session_relative_time(rec.created_at as i64);
            let meta_line = if rec.agent_name.is_empty() {
                rel_time
            } else {
                format!("{rel_time} · @{}", rec.agent_name)
            };
            let view_doc_path = rec
                .result_file
                .as_ref()
                .filter(|p| p.is_file())
                .cloned()
                .or_else(|| rec.prompt_file.clone());

            let card_actions = if is_confirming_del {
                h_flex()
                    .flex_wrap()
                    .pt_0p5()
                    .gap_1()
                    .justify_end()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .text_color(tokens.danger.fg)
                            .child("确认整删目录？"),
                    )
                    .child(
                        Button::new(SharedString::from(format!("new-req-hist-del-cancel-{hi}")))
                            .ghost()
                            .with_size(Size::XSmall)
                            .label("取消")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirming_delete_discovery_id = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("new-req-hist-del-ok-{hi}")))
                            .danger()
                            .with_size(Size::XSmall)
                            .label("确认删除")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.delete_discovery_record(&rid_del_confirm, cx);
                            })),
                    )
            } else {
                h_flex()
                    .flex_wrap()
                    .pt_0p5()
                    .gap_1()
                    .justify_end()
                    .items_center()
                    .when_some(view_doc_path, |el, doc_p| {
                        el.child(
                            Button::new(SharedString::from(format!("new-req-hist-view-md-{hi}")))
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::FileText)
                                .label("查看结果")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.close_all_modals();
                                    this.open_file_for_editing(&doc_p, 1, 1, window, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new(SharedString::from(format!("new-req-hist-load-{hi}")))
                            .ghost()
                            .with_size(Size::XSmall)
                            .label("载入")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.load_discovery_record(&rid_load, window, cx);
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "new-req-hist-promote-{hi}"
                        )))
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::ArrowRight)
                        .label(if is_promoted {
                            "查看变更"
                        } else {
                            "一键转正"
                        })
                        .when(is_ready, |b| b.primary())
                        .when(!is_ready, |b| b.secondary())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.quick_promote_discovery_now(&rid_promote, window, cx);
                        })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("new-req-hist-del-{hi}")))
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Trash)
                            .tooltip("删除此孵化记录与关联目录")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.confirming_delete_discovery_id = Some(rid_del_ask.clone());
                                this.confirming_clear_discovery_history = false;
                                cx.notify();
                            })),
                    )
            };

            history_list = history_list.child(
                v_flex()
                    .id(SharedString::from(format!("new-req-hist-{hi}")))
                    .flex_shrink_0()
                    .p_2()
                    .gap_1p5()
                    .rounded_md()
                    .bg(if is_promoting || is_selected {
                        tokens.row_active
                    } else {
                        theme.popover
                    })
                    .border_1()
                    .border_color(if is_promoting {
                        theme.primary
                    } else if is_selected {
                        theme.primary.opacity(0.6)
                    } else {
                        theme.border
                    })
                    .child(
                        h_flex()
                            .items_start()
                            .justify_between()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(title_text),
                            )
                            .child(if is_promoted {
                                ui_tokens::status_pill(
                                    format!(
                                        "已转正{}",
                                        rec.promoted_change
                                            .as_deref()
                                            .map(|c| format!(" · {c}"))
                                            .unwrap_or_default()
                                    ),
                                    &tokens.success,
                                )
                            } else if is_ready {
                                ui_tokens::status_pill("已定型", &tokens.info)
                            } else {
                                ui_tokens::status_pill("孵化中", &tokens.purple)
                            }),
                    )
                    .when_some(
                        rec.suggested_slug
                            .as_ref()
                            .filter(|s| !s.trim().is_empty())
                            .cloned(),
                        |el, slug_chip| {
                            el.child(
                                div()
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(theme.primary)
                                    .truncate()
                                    .child(format!("建议标识: {slug_chip}")),
                            )
                        },
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(tokens.text_muted)
                            .child(meta_line),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(preview_snip),
                    )
                    .child(card_actions),
            );
        }
    }

    let app_weak_roots = cx.weak_entity();
    let spec_roots_menu = spec_roots.clone();
    let selected_root_for_menu = selected_spec_root.clone();
    let spec_root_row = h_flex()
        .flex_shrink_0()
        .gap_2()
        .items_center()
        .child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("需求存放路径 (OpenSpec 根目录)"),
        )
        .child(
            div().flex_1().min_w(px(0.)).child(
                Button::new("new-req-spec-root-picker")
                    .secondary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::FolderGit2)
                    .label(spec_root_label)
                    .tooltip(spec_root_tooltip)
                    .dropdown_menu(move |mut menu, _, _| {
                        for (lbl, path) in &spec_roots_menu {
                            let p_pick = path.clone();
                            let checked = selected_root_for_menu
                                .as_ref()
                                .is_some_and(|sel| same_modal_path(sel, path));
                            let w = app_weak_roots.clone();
                            menu = menu.item(
                                PopupMenuItem::new(format!("{lbl}  ({})", path.display()))
                                    .checked(checked)
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = w.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.new_req_selected_spec_root =
                                                    Some(p_pick.clone());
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
        .child(
            Button::new("new-req-spec-root-browse")
                .ghost()
                .with_size(Size::XSmall)
                .icon(LucideIcon::FolderOpen)
                .label("选择目录")
                .tooltip("从本地文件系统选取自定义 OpenSpec 根目录")
                .on_click(cx.listener(|_, _, _, cx| {
                    let rx = cx.prompt_for_paths(PathPromptOptions {
                        files: false,
                        directories: true,
                        multiple: false,
                        prompt: Some("选择需求存放路径（OpenSpec 根目录）".into()),
                    });
                    cx.spawn(async move |this, cx| {
                        let Ok(Ok(Some(paths))) = rx.await else {
                            return;
                        };
                        let Some(picked) = paths.into_iter().next() else {
                            return;
                        };
                        let _ = this.update(cx, |app, cx| {
                            app.new_req_selected_spec_root = Some(picked);
                            cx.notify();
                        });
                    })
                    .detach();
                })),
        );

    let mut form_col = v_flex()
        .size_full()
        .overflow_hidden()
        .pr_3()
        .gap_2p5()
        .child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if is_direct {
                    "仅在选定规范路径生成 OpenSpec 变更与需求文档（不会提前写业务子仓），可选直接派发提案起草"
                } else {
                    "由 AI 结合代码库与既有规范做只读扩展分析，不修改业务代码；定型后可一键拍板生成完整需求文档"
                }),
        );

    if is_direct && promoting_id.is_some() {
        form_col = form_col.child(
            h_flex()
                .flex_shrink_0()
                .px_2p5()
                .py_1()
                .gap_2()
                .items_center()
                .justify_between()
                .rounded_md()
                .bg(tokens.info.bg)
                .border_1()
                .border_color(tokens.info.border)
                .child(
                    div()
                        .text_xs()
                        .text_color(tokens.info.fg)
                        .child("已从孵化历史预填需求与推荐标识，创建成功后将自动标记「已转正」"),
                )
                .child(
                    Button::new("modal-new-req-clear-promoting")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.promoting_discovery_id = None;
                            cx.notify();
                        })),
                ),
        );
    }

    if is_direct {
        form_col = form_col
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_3()
                    .items_center()
                    .child(
                        ui_tokens::segmented_bar(&theme)
                            .child(
                                ui_tokens::segmented_item(
                                    "new-req-flow-quick",
                                    "轻量变更 (Quick)",
                                    is_quick,
                                    &theme,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.board_quick_mode = FlowMode::Quick;
                                    cx.notify();
                                })),
                            )
                            .child(
                                ui_tokens::segmented_item(
                                    "new-req-flow-full",
                                    "完整规范 (Full)",
                                    !is_quick,
                                    &theme,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.board_quick_mode = FlowMode::SpecDriven;
                                    cx.notify();
                                })),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&app.board_quick_slug_input).small()),
                    ),
            )
            .when_some(preview_line, |el, line| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(line),
                )
            });
    }

    form_col = form_col
        .child(spec_root_row)
        .child(render_rich_brief_editor(
            "new-req-modal",
            RichBriefTarget::Discovery,
            &app.board_discovery_input.clone(),
            &app.board_discovery_attachments.clone(),
            app.board_discovery_view_mode,
            &theme,
            cx,
        ))
        .child(
            h_flex()
                .mt_auto()
                .flex_shrink_0()
                .justify_end()
                .items_center()
                .gap_2()
                .when_some(target_ws_id, |el, ws_id| {
                    let choice = app.board_discovery_session.clone();
                    el.child(render_board_session_selector(
                        "modal-new-req-session",
                        Size::Small,
                        app,
                        ws_id,
                        &choice,
                        |this, c, cx| {
                            this.board_discovery_session = c;
                            cx.notify();
                        },
                        cx,
                    ))
                })
                .child(
                    Button::new("modal-new-req-cancel")
                        .ghost()
                        .with_size(Size::Small)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_all_modals();
                            cx.notify();
                        })),
                )
                .when(!is_direct, |el| {
                    el.child(
                        Button::new("modal-new-req-finalize-proposal")
                            .secondary()
                            .with_size(Size::Small)
                            .icon(LucideIcon::FileCheck)
                            .label("拍板生成完整需求文档")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(expected_ws) = target_ws_id
                                    && this.active_workspace_id != Some(expected_ws)
                                {
                                    this.set_notice(
                                        true,
                                        "目标工作区上下文已变更，请重新打开弹窗确认",
                                        cx,
                                    );
                                    return;
                                }
                                this.finalize_discovery_to_proposal(None, window, cx);
                            })),
                    )
                })
                .child(if is_direct {
                    Button::new("modal-new-req-submit-direct")
                        .primary()
                        .with_size(Size::Small)
                        .icon(LucideIcon::Sparkles)
                        .label("创建并起草提案")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(expected_ws) = target_ws_id
                                && this.active_workspace_id != Some(expected_ws)
                            {
                                this.set_notice(
                                    true,
                                    "目标工作区上下文已变更，请重新打开弹窗确认",
                                    cx,
                                );
                                return;
                            }
                            this.quick_create_change_from_ui(window, cx);
                        }))
                } else {
                    Button::new("modal-new-req-submit-incubate")
                        .primary()
                        .with_size(Size::Small)
                        .icon(LucideIcon::Sparkles)
                        .label("探索代码并扩写场景")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(expected_ws) = target_ws_id
                                && this.active_workspace_id != Some(expected_ws)
                            {
                                this.set_notice(
                                    true,
                                    "目标工作区上下文已变更，请重新打开弹窗确认",
                                    cx,
                                );
                                return;
                            }
                            this.board_start_discovery(window, cx);
                        }))
                }),
        );

    let history_col = v_flex()
        .size_full()
        .overflow_hidden()
        .rounded_md()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .flex_shrink_0()
                .px_2p5()
                .py_2()
                .gap_1p5()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::Clock)
                                .size(px(13.))
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("孵化历史"),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(theme.muted)
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("{}", history.len())),
                        ),
                )
                .when(!history.is_empty(), |el| {
                    if confirming_clear_all {
                        el.child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(
                                    Button::new("new-req-hist-clear-cancel")
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .label("取消")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirming_clear_discovery_history = false;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("new-req-hist-clear-confirm")
                                        .danger()
                                        .with_size(Size::XSmall)
                                        .label("确认清空")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.clear_all_discovery_history(cx);
                                        })),
                                ),
                        )
                    } else {
                        el.child(
                            Button::new("new-req-hist-clear-all")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Trash)
                                .label("清空历史")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirming_clear_discovery_history = true;
                                    this.confirming_delete_discovery_id = None;
                                    cx.notify();
                                })),
                        )
                    }
                }),
        )
        .child(history_list);

    v_flex()
        .id("modal-new-req-card")
        .relative()
        .occlude()
        .overflow_hidden()
        .w(px(w))
        .h(px(h))
        .max_w(px(1200.))
        .max_h(px(820.))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_action(cx.listener(|this, _: &gpui_kit::component::input::Paste, window, cx| {
            if this.consume_recent_brief_editor_paste_event() {
                cx.stop_propagation();
                return;
            }
            if this
                .board_quick_slug_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            {
                return;
            }
            if let Some(item) = cx.read_from_clipboard()
                && this.handle_brief_clipboard_paste(RichBriefTarget::Discovery, &item, window, cx)
            {
                cx.stop_propagation();
            }
        }))
        .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
            let mut added_refs: Vec<(PathBuf, bool)> = Vec::new();
            for p in paths.paths() {
                if p.as_os_str().is_empty() {
                    continue;
                }
                match this.copy_or_link_brief_attachment(RichBriefTarget::Discovery, p) {
                    Ok((saved_path, _)) => {
                        let is_img = is_image_preview_file(&saved_path);
                        added_refs.push((saved_path, is_img));
                    }
                    Err(e) => {
                        this.set_notice(true, format!("添加拖拽文件失败: {e}"), cx);
                    }
                }
            }
            if !added_refs.is_empty() {
                let count = added_refs.len();
                this.insert_brief_markdown_refs(RichBriefTarget::Discovery, &added_refs, window, cx);
                this.set_notice(false, format!("已插入 {count} 个参考文件引用"), cx);
            }
        }))
        .child(
            h_flex()
                .flex_shrink_0()
                .justify_between()
                .items_center()
                .gap_3()
                .child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .flex_wrap()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    Icon::new(if is_direct {
                                        LucideIcon::Plus
                                    } else {
                                        LucideIcon::Compass
                                    })
                                    .size(px(16.))
                                    .text_color(theme.primary),
                                )
                                .child(
                                    div()
                                        .text_base()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child("新建需求"),
                                )
                                .child(
                                    div()
                                        .id("modal-new-req-target-badge")
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(target_badge_tip.clone()).build(window, cx)
                                        })
                                        .child(ui_tokens::status_pill(
                                            target_badge_label,
                                            &tokens.info,
                                        )),
                                ),
                        )
                        .child(
                            ui_tokens::segmented_bar(&theme)
                                .child(
                                    ui_tokens::segmented_item_with_icon(
                                        "new-req-tab-incubate",
                                        LucideIcon::Compass,
                                        "只读孵化（推荐先探讨）",
                                        !is_direct,
                                        &theme,
                                    )
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.set_new_req_mode(
                                            NewRequirementMode::Incubate,
                                            window,
                                            cx,
                                        );
                                    })),
                                )
                                .child(
                                    ui_tokens::segmented_item_with_icon(
                                        "new-req-tab-direct",
                                        LucideIcon::Plus,
                                        "直接建变更（Quick / Full）",
                                        is_direct,
                                        &theme,
                                    )
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.set_new_req_mode(
                                            NewRequirementMode::DirectChange,
                                            window,
                                            cx,
                                        );
                                    })),
                                ),
                        ),
                )
                .child(
                    Button::new("modal-new-req-close")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_all_modals();
                            cx.notify();
                        })),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h(px(240.))
                .overflow_hidden()
                .child(
                    h_resizable("new-req-modal-split")
                        .child(
                            resizable_panel()
                                .size_range(px(380.)..Pixels::MAX)
                                .child(form_col),
                        )
                        .child(
                            resizable_panel()
                                .size(px(290.))
                                .size_range(px(220.)..px(420.))
                                .child(history_col),
                        ),
                ),
        )
        .child(render_box_resize_grip(
            "new-req",
            (940.0, 590.0),
            (660.0, 440.0),
            &theme,
            cx,
        ))
        .into_any_element()
}

/// 两段式需求变更弹窗（仅修订 proposal.md 与递增版本号，不直接覆写技术方案与任务）
fn render_amend_requirement_modal(
    app: &mut ArbiterApp,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let (w, h) = app.box_size("amend-req", 820.0, 560.0);
    let two_phase = app.amend_modal_two_phase;
    let target_ctx = app.amend_modal_target.clone();
    let target_ws_id = target_ctx
        .as_ref()
        .map(|t| t.workspace_id)
        .or(app.active_workspace_id);
    let target_ws_name = target_ctx
        .as_ref()
        .map(|t| t.workspace_name.clone())
        .or_else(|| app.active_workspace().map(|w| w.name))
        .unwrap_or_else(|| "未命名工作区".to_string());
    let target_change_slug = target_ctx
        .as_ref()
        .and_then(|t| t.change_slug.clone())
        .or_else(|| {
            target_ws_id.and_then(|ws_id| {
                app.resolve_active_spec_root_and_change(ws_id)
                    .map(|(_, c)| c)
            })
        });
    let target_spec_root = target_ctx
        .as_ref()
        .and_then(|t| t.spec_root.clone())
        .or_else(|| {
            target_ws_id.and_then(|ws_id| {
                app.resolve_active_spec_root_and_change(ws_id)
                    .map(|(r, _)| r)
            })
        });
    let target_badge_label = match target_change_slug.as_deref() {
        Some(slug) if !slug.is_empty() => {
            format!("目标工作区：{target_ws_name} · 变更：{slug}")
        }
        _ => format!("目标工作区：{target_ws_name}"),
    };
    let target_badge_tip = target_spec_root
        .as_ref()
        .map(|p| format!("规范根目录: {}", p.display()));
    let online_explore_target = two_phase
        && target_ws_id
            .is_some_and(|ws_id| app.is_amend_finalize_targeting_online_explore(ws_id));

    v_flex()
        .id("modal-amend-requirement-card")
        .relative()
        .occlude()
        .overflow_hidden()
        .w(px(w))
        .h(px(h))
        .min_w(px(560.))
        .min_h(px(400.))
        .max_w(px(1120.))
        .max_h(px(780.))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_action(cx.listener(|this, _: &gpui_kit::component::input::Paste, window, cx| {
            if this.consume_recent_brief_editor_paste_event() {
                cx.stop_propagation();
                return;
            }
            if let Some(item) = cx.read_from_clipboard()
                && this.handle_brief_clipboard_paste(RichBriefTarget::Amend, &item, window, cx)
            {
                cx.stop_propagation();
            }
        }))
        .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
            let mut added_refs: Vec<(PathBuf, bool)> = Vec::new();
            for p in paths.paths() {
                if p.as_os_str().is_empty() {
                    continue;
                }
                match this.copy_or_link_brief_attachment(RichBriefTarget::Amend, p) {
                    Ok((saved_path, _)) => {
                        let is_img = is_image_preview_file(&saved_path);
                        added_refs.push((saved_path, is_img));
                    }
                    Err(e) => {
                        this.set_notice(true, format!("添加拖拽文件失败: {e}"), cx);
                    }
                }
            }
            if !added_refs.is_empty() {
                let count = added_refs.len();
                this.insert_brief_markdown_refs(RichBriefTarget::Amend, &added_refs, window, cx);
                this.set_notice(false, format!("已插入 {count} 个参考文件引用"), cx);
            }
        }))
        .child(
            h_flex()
                .flex_shrink_0()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .child(
                            Icon::new(LucideIcon::Pencil)
                                .size(px(16.))
                                .text_color(theme.primary),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("发起需求变更（仅修订需求，不直接覆写技术方案）"),
                        )
                        .child(
                            div()
                                .id("modal-amend-target-badge")
                                .when_some(target_badge_tip, |el, tip| {
                                    el.tooltip(move |window, cx| {
                                        Tooltip::new(tip.clone()).build(window, cx)
                                    })
                                })
                                .child(ui_tokens::status_pill(target_badge_label, &tokens.info)),
                        ),
                )
                .child(
                    Button::new("modal-amend-close")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_amend_modal = false;
                            this.amend_modal_target = None;
                            this.attachment_image_preview = None;
                            cx.notify();
                        })),
                ),
        )
        .child(
            v_flex()
                .flex_shrink_0()
                .gap_1p5()
                .child(
                    ui_tokens::segmented_bar(&theme)
                        .child(
                            ui_tokens::segmented_item_with_icon(
                                "amend-mode-two-phase",
                                LucideIcon::Compass,
                                "① 先结合已有实现只读探索梳理变更项（推荐）→ 拍板仅更新需求",
                                two_phase,
                                &theme,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.amend_modal_two_phase = true;
                                cx.notify();
                            })),
                        )
                        .child(
                            ui_tokens::segmented_item_with_icon(
                                "amend-mode-direct",
                                LucideIcon::FileCheck,
                                "② 直接修订需求文档（递增版本号）",
                                !two_phase,
                                &theme,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.amend_modal_two_phase = false;
                                cx.notify();
                            })),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(tokens.text_secondary)
                        .child(if two_phase {
                            "阶段一由所选 AI 会话只读排查对现网代码与已完成任务的影响项；拍板更新 proposal.md 后再前往「② 方案」增量重算方案与任务。"
                        } else {
                            "直接递增 proposal.md 版本号并记录变更简述、标脏进行中/待审任务并向全员发送变更告警（不自动覆写技术方案与 tasks.md）。"
                        }),
                )
                .when(online_explore_target, |el| {
                    el.child(
                        h_flex()
                            .px_2p5()
                            .py_1()
                            .gap_1p5()
                            .items_center()
                            .rounded_md()
                            .border_1()
                            .border_color(tokens.info.border)
                            .bg(tokens.info.bg)
                            .child(
                                Icon::new(LucideIcon::Info)
                                    .size(px(13.))
                                    .text_color(tokens.info.fg),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(tokens.info.fg)
                                    .child("将沿用当前探索会话上下文直接拍板修订，可补充或留空说明"),
                            ),
                    )
                }),
        )
        .child(render_rich_brief_editor(
            "amend-modal",
            RichBriefTarget::Amend,
            &app.amend_modal_input.clone(),
            &app.amend_modal_attachments.clone(),
            app.amend_modal_view_mode,
            &theme,
            cx,
        ))
        .child(
            h_flex()
                .flex_shrink_0()
                .justify_between()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .when_some(target_ws_id.filter(|_| two_phase), |el, ws_id| {
                            let choice = app.amend_explore_session_choice_for(ws_id);
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("探索会话:"),
                            )
                            .child(render_board_session_selector(
                                "modal-amend-explore-session",
                                Size::Small,
                                app,
                                ws_id,
                                &choice,
                                |this, c, cx| {
                                    this.set_amend_explore_session_choice(c, cx);
                                },
                                cx,
                            ))
                        }),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            Button::new("modal-amend-cancel")
                                .ghost()
                                .with_size(Size::Small)
                                .label("取消")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_amend_modal = false;
                                    this.amend_modal_target = None;
                                    cx.notify();
                                })),
                        )
                        .when(two_phase, |el| {
                            el.child(
                                Button::new("modal-amend-finalize-only")
                                    .secondary()
                                    .with_size(Size::Small)
                                    .icon(LucideIcon::FileCheck)
                                    .label("拍板仅更新需求文档（v+1）")
                                    .tooltip(if online_explore_target {
                                        "将沿用当前探索会话上下文直接拍板修订 proposal.md（允许正文留空）"
                                    } else {
                                        "依据上方变更说明直接拍板修订 proposal.md"
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if let Some(expected_ws) = target_ws_id
                                            && this.active_workspace_id != Some(expected_ws)
                                        {
                                            this.set_notice(
                                                true,
                                                "目标工作区上下文已变更，请重新打开弹窗确认",
                                                cx,
                                            );
                                            return;
                                        }
                                        this.submit_amend_proposal_only(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("modal-amend-explore")
                                    .primary()
                                    .with_size(Size::Small)
                                    .icon(LucideIcon::Compass)
                                    .label("发起只读影响探索")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if let Some(expected_ws) = target_ws_id
                                            && this.active_workspace_id != Some(expected_ws)
                                        {
                                            this.set_notice(
                                                true,
                                                "目标工作区上下文已变更，请重新打开弹窗确认",
                                                cx,
                                            );
                                            return;
                                        }
                                        this.submit_amend_explore(window, cx);
                                    })),
                            )
                        })
                        .when(!two_phase, |el| {
                            el.child(
                                Button::new("modal-amend-submit-direct")
                                    .primary()
                                    .with_size(Size::Small)
                                    .icon(LucideIcon::FileCheck)
                                    .label("确认仅更新需求文档（v+1）")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if let Some(expected_ws) = target_ws_id
                                            && this.active_workspace_id != Some(expected_ws)
                                        {
                                            this.set_notice(
                                                true,
                                                "目标工作区上下文已变更，请重新打开弹窗确认",
                                                cx,
                                            );
                                            return;
                                        }
                                        this.submit_amend_proposal_only(window, cx);
                                    })),
                            )
                        }),
                ),
        )
        .child(render_box_resize_grip(
            "amend-req",
            (820.0, 560.0),
            (560.0, 400.0),
            &theme,
            cx,
        ))
        .into_any_element()
}

/// 「提 Bug」弹窗：复用富文本编辑器（粘贴截图 / 拖入文件），附件落在独立 `bug-<ts>/` 草稿目录
fn render_bug_modal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let (w, h) = app.box_size("bug-modal", 820.0, 600.0);
    let severity = app.bug_modal_severity;

    let mut severity_bar = ui_tokens::segmented_bar(&theme);
    for sev in [
        arbiter_swarm::BugSeverity::P0,
        arbiter_swarm::BugSeverity::P1,
        arbiter_swarm::BugSeverity::P2,
        arbiter_swarm::BugSeverity::P3,
    ] {
        severity_bar = severity_bar.child(
            ui_tokens::segmented_item(
                SharedString::from(format!("bug-sev-{}", sev.as_str())),
                sev.as_str(),
                severity == sev,
                &theme,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.bug_modal_severity = sev;
                cx.notify();
            })),
        );
    }

    v_flex()
        .id("modal-bug-card")
        .relative()
        .occlude()
        .overflow_hidden()
        .w(px(w))
        .h(px(h))
        .min_w(px(560.))
        .min_h(px(420.))
        .max_w(px(1120.))
        .max_h(px(780.))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_action(cx.listener(|this, _: &gpui_kit::component::input::Paste, window, cx| {
            if this.consume_recent_brief_editor_paste_event() {
                cx.stop_propagation();
                return;
            }
            if let Some(item) = cx.read_from_clipboard()
                && this.handle_brief_clipboard_paste(RichBriefTarget::Bug, &item, window, cx)
            {
                cx.stop_propagation();
            }
        }))
        .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
            let mut added_refs: Vec<(PathBuf, bool)> = Vec::new();
            for p in paths.paths() {
                if p.as_os_str().is_empty() {
                    continue;
                }
                match this.copy_or_link_brief_attachment(RichBriefTarget::Bug, p) {
                    Ok((saved_path, _)) => {
                        let is_img = is_image_preview_file(&saved_path);
                        added_refs.push((saved_path, is_img));
                    }
                    Err(e) => {
                        this.set_notice(true, format!("添加拖拽文件失败: {e}"), cx);
                    }
                }
            }
            if !added_refs.is_empty() {
                let count = added_refs.len();
                this.insert_brief_markdown_refs(RichBriefTarget::Bug, &added_refs, window, cx);
                this.set_notice(false, format!("已插入 {count} 个参考文件引用"), cx);
            }
        }))
        .child(
            h_flex()
                .flex_shrink_0()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::TriangleAlert)
                                .size(px(16.))
                                .text_color(theme.primary),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("提 Bug（测试缺陷，提报后由 AI 归因、用户确认）"),
                        ),
                )
                .child(
                    Button::new("modal-bug-close")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_bug_modal(cx);
                        })),
                ),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(Input::new(&app.bug_title_input)),
                )
                .child(severity_bar)
                .child(
                    div()
                        .w(px(190.))
                        .flex_shrink_0()
                        .child(Input::new(&app.bug_task_input)),
                ),
        )
        .child(render_rich_brief_editor(
            "bug-modal",
            RichBriefTarget::Bug,
            &app.bug_modal_input.clone(),
            &app.bug_modal_attachments.clone(),
            app.bug_modal_view_mode,
            &theme,
            cx,
        ))
        .child(
            h_flex()
                .flex_shrink_0()
                .justify_end()
                .items_center()
                .gap_2()
                .child(
                    Button::new("modal-bug-cancel")
                        .ghost()
                        .with_size(Size::Small)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_bug_modal(cx);
                        })),
                )
                .child(
                    Button::new("modal-bug-submit")
                        .primary()
                        .with_size(Size::Small)
                        .icon(LucideIcon::Check)
                        .label("提交 Bug")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.submit_bug(window, cx);
                        })),
                ),
        )
        .child(render_box_resize_grip(
            "bug-modal",
            (820.0, 600.0),
            (560.0, 420.0),
            &theme,
            cx,
        ))
        .into_any_element()
}

/// 通用需求变更 Diff 预览弹窗（兼容站内版本漂移、外部规范仓本地/上游/远端默认分支变更）
fn render_external_drift_diff_modal(
    app: &mut ArbiterApp,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let (w, h) = app.box_size("external-drift", 840.0, 560.0);
    let drift_opt = app.external_proposal_drift.clone();

    let Some(drift) = drift_opt else {
        return v_flex()
            .id("modal-external-drift-diff-card")
            .relative()
            .occlude()
            .w(px(500.))
            .p_5()
            .gap_3()
            .rounded_xl()
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .shadow_xl()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("需求变更 Diff 预览"),
                    )
                    .child(
                        Button::new("modal-drift-empty-close-x")
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::X)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_external_drift_diff_modal = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("当前暂无需求变更漂移记录。"),
            )
            .child(
                h_flex().justify_end().child(
                    Button::new("modal-drift-empty-close")
                        .ghost()
                        .with_size(Size::Small)
                        .label("关闭")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_external_drift_diff_modal = false;
                            cx.notify();
                        })),
                ),
            )
            .into_any_element();
    };

    let remote_probe = drift.remote_probe.clone();
    let can_safe_pull = remote_probe
        .as_ref()
        .is_some_and(|p| p.behind_count > 0 && !p.dirty_worktree);
    let dirty_worktree = remote_probe.as_ref().is_some_and(|p| p.dirty_worktree);
    let behind_count = remote_probe.as_ref().map(|p| p.behind_count).unwrap_or(0);
    let default_branch_ref = remote_probe
        .as_ref()
        .and_then(|p| p.default_branch_ref.clone());
    let default_behind = remote_probe
        .as_ref()
        .map(|p| p.default_branch_behind_count)
        .unwrap_or(0);
    let default_commits = remote_probe
        .as_ref()
        .map(|p| p.default_branch_commits.clone())
        .unwrap_or_default();
    let default_diff = remote_probe
        .as_ref()
        .map(|p| p.default_branch_proposal_diff.clone())
        .unwrap_or_default();
    let has_default_branch_drift = default_branch_ref.is_some()
        && (default_behind > 0 || !default_diff.trim().is_empty());

    let overlay_drifted = app.active_workspace_id.is_some_and(|ws_id| {
        let ov = app.hub.flow_get_overlay(ws_id);
        arbiter_swarm::is_proposal_design_drifted(&ov) || ov.design_sync_in_progress
    });
    let is_drifted = overlay_drifted
        || drift.local_drifted
        || behind_count > 0
        || has_default_branch_drift
        || !drift.diff_unified.trim().is_empty();

    let append_diff_section = |mut container: Stateful<Div>,
                               prefix: &str,
                               header: String,
                               diff_text: &str,
                               theme: &Theme,
                               tokens: &ui_tokens::UiTokens|
     -> Stateful<Div> {
        container = container.child(
            div()
                .px_2p5()
                .py_1()
                .border_b_1()
                .border_color(theme.border)
                .bg(ui_tokens::card_surface_bg(theme))
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(header),
        );
        for (idx, line) in diff_text.lines().enumerate() {
            let (bg, fg, is_bold) = if line.starts_with("@@") {
                (tokens.info.bg, tokens.info.fg, true)
            } else if line.starts_with("+++") || line.starts_with("---") {
                (theme.muted.opacity(0.4), theme.muted_foreground, true)
            } else if line.starts_with('+') {
                (tokens.diff_add_bg, tokens.diff_add_fg, false)
            } else if line.starts_with('-') {
                (tokens.diff_del_bg, tokens.diff_del_fg, false)
            } else {
                (theme.transparent, theme.foreground, false)
            };

            container = container.child(
                div()
                    .id(SharedString::from(format!("{prefix}-{idx}")))
                    .w_full()
                    .px_2p5()
                    .py(px(1.5))
                    .bg(bg)
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(fg)
                    .when(is_bold, |el| el.font_weight(FontWeight::SEMIBOLD))
                    .child(if line.is_empty() {
                        " ".to_string()
                    } else {
                        line.to_string()
                    }),
            );
        }
        container
    };

    let mut diff_rows = v_flex()
        .id("modal-external-drift-diff-scroll")
        .flex_1()
        .min_h(px(180.))
        .overflow_y_scroll()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .py_1();

    let has_local_diff = !drift.diff_unified.trim().is_empty();
    let has_def_diff = !default_diff.trim().is_empty();
    if !has_local_diff && !has_def_diff {
        let empty_msg = if behind_count > 0 {
            "远端上游分支 @{u} 存在未拉取新提交；点击下方「安全拉取（git pull --ff-only）」同步本地后即可查看完整行级 Diff。"
        } else if has_default_branch_drift {
            "远端默认分支存在新提交但暂无文本行级差异。"
        } else {
            "当前本地 proposal.md 内容与已记录基线一致，暂无行级差异。"
        };
        diff_rows = diff_rows.child(
            div()
                .p_4()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(empty_msg),
        );
    } else {
        if has_local_diff {
            let local_hdr = if drift.diff_source_label.trim().is_empty() {
                "本地 proposal.md 与方案基线差异".to_string()
            } else {
                format!("{}差异（相对方案基线）", drift.diff_source_label.trim())
            };
            diff_rows = append_diff_section(
                diff_rows,
                "drift-diff-local",
                local_hdr,
                &drift.diff_unified,
                &theme,
                &tokens,
            );
        }
        if has_def_diff {
            let ref_lbl = default_branch_ref.as_deref().unwrap_or("默认分支");
            diff_rows = append_diff_section(
                diff_rows,
                "drift-diff-default-branch",
                format!("远端默认分支差异（{ref_lbl} vs 本地 proposal.md）"),
                &default_diff,
                &theme,
                &tokens,
            );
        }
    }

    let mut status_blocks = v_flex()
        .id("modal-external-drift-status-scroll")
        .flex_shrink_0()
        .max_h(px(160.))
        .overflow_y_scroll()
        .gap_1p5();
    if let Some(probe) = &remote_probe {
        if dirty_worktree {
            let msg = if probe.behind_count > 0 || has_default_branch_drift {
                format!(
                    "本地规范仓工作树存在未提交改动，已禁用自动 pull 与默认分支覆盖同步（上游领先 {} 个提交，默认分支领先 {} 个提交；请先处理本地改动，或仅发起只读影响探索）",
                    probe.behind_count, probe.default_branch_behind_count
                )
            } else {
                "本地存在未提交修改，禁止自动 pull 覆盖".to_string()
            };
            status_blocks = status_blocks.child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .items_center()
                    .rounded_md()
                    .bg(tokens.danger.bg)
                    .border_1()
                    .border_color(tokens.danger.border)
                    .child(
                        Icon::new(LucideIcon::TriangleAlert)
                            .size(px(14.))
                            .text_color(tokens.danger.fg),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tokens.danger.fg)
                            .child(msg),
                    ),
            );
        } else if probe.behind_count > 0 {
            status_blocks = status_blocks.child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .items_center()
                    .rounded_md()
                    .bg(tokens.warning.bg)
                    .border_1()
                    .border_color(tokens.warning.border)
                    .child(
                        Icon::new(LucideIcon::ArrowDownToLine)
                            .size(px(14.))
                            .text_color(tokens.warning.fg),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(tokens.warning.fg)
                            .child(format!(
                                "远端规范仓 @{{u}} 有 {} 个新提交影响当前 proposal.md（工作树干净，可安全快进拉取）",
                                probe.behind_count
                            )),
                    ),
            );
        }

        if has_default_branch_drift && !dirty_worktree {
            let ref_lbl = default_branch_ref.as_deref().unwrap_or("默认分支");
            let def_msg = if default_behind > 0 {
                format!(
                    "远端默认分支 {ref_lbl} 有 {default_behind} 个新提交更新了 proposal.md（工作树干净，可点击「仅同步最新 proposal.md 并更新方案」）"
                )
            } else {
                format!(
                    "远端默认分支 {ref_lbl} 的 proposal.md 与本地存在差异（工作树干净，可点击「仅同步最新 proposal.md 并更新方案」）"
                )
            };
            status_blocks = status_blocks.child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .items_center()
                    .rounded_md()
                    .bg(tokens.info.bg)
                    .border_1()
                    .border_color(tokens.info.border)
                    .child(
                        Icon::new(LucideIcon::GitBranch)
                            .size(px(14.))
                            .text_color(tokens.info.fg),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(tokens.info.fg)
                            .child(def_msg),
                    ),
            );
        }

        if !probe.remote_commits.is_empty() {
            let mut commit_box = v_flex()
                .p_2()
                .gap_0p5()
                .rounded_md()
                .bg(ui_tokens::card_surface_bg(&theme))
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("远端上游 (@{u}) 待拉取提交："),
                );
            for c in probe.remote_commits.iter().take(6) {
                commit_box = commit_box.child(
                    div()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(c.clone()),
                );
            }
            if probe.remote_commits.len() > 6 {
                commit_box = commit_box.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("... 以及另外 {} 个提交", probe.remote_commits.len() - 6)),
                );
            }
            status_blocks = status_blocks.child(commit_box);
        }

        if !default_commits.is_empty() {
            let ref_lbl = default_branch_ref.as_deref().unwrap_or("默认分支");
            let mut def_commit_box = v_flex()
                .p_2()
                .gap_0p5()
                .rounded_md()
                .bg(ui_tokens::card_surface_bg(&theme))
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(format!("远端默认分支 ({ref_lbl}) 新增提交：")),
                );
            for c in default_commits.iter().take(6) {
                def_commit_box = def_commit_box.child(
                    div()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(c.clone()),
                );
            }
            if default_commits.len() > 6 {
                def_commit_box = def_commit_box.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("... 以及另外 {} 个提交", default_commits.len() - 6)),
                );
            }
            status_blocks = status_blocks.child(def_commit_box);
        }

        if let Some(err) = &probe.error
            && !err.trim().is_empty()
        {
            status_blocks = status_blocks.child(
                div()
                    .text_xs()
                    .text_color(tokens.warning.fg)
                    .child(format!("远端探测提示: {err}")),
            );
        }
    }

    let ver_pill = if drift.baseline_version != drift.current_version {
        format!("v{} → v{}", drift.baseline_version, drift.current_version)
    } else {
        format!("v{}", drift.current_version)
    };

    v_flex()
        .id("modal-external-drift-diff-card")
        .relative()
        .occlude()
        .overflow_hidden()
        .w(px(w))
        .h(px(h))
        .max_w(px(1160.))
        .max_h(px(800.))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .flex_shrink_0()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .child(
                            Icon::new(LucideIcon::FileDiff)
                                .size(px(16.))
                                .text_color(theme.primary),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("需求变更 Diff 预览"),
                        )
                        .child(ui_tokens::status_pill(
                            drift.change_slug.clone(),
                            &tokens.info,
                        ))
                        .when(!drift.diff_source_label.trim().is_empty(), |el| {
                            el.child(ui_tokens::status_pill(
                                drift.diff_source_label.clone(),
                                &tokens.info,
                            ))
                        })
                        .child(ui_tokens::status_pill(ver_pill, &tokens.warning))
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(
                                    div()
                                        .font_family("Menlo")
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(tokens.diff_add_fg)
                                        .child(format!("+{}", drift.added_lines)),
                                )
                                .child(
                                    div()
                                        .font_family("Menlo")
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(tokens.diff_del_fg)
                                        .child(format!("-{}", drift.removed_lines)),
                                ),
                        ),
                )
                .child(
                    Button::new("modal-drift-close-x")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_external_drift_diff_modal = false;
                            cx.notify();
                        })),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .font_family("Menlo")
                .text_xs()
                .text_color(theme.muted_foreground)
                .truncate()
                .child(format!("规范仓库: {}", drift.spec_root.display())),
        )
        .child(status_blocks)
        .child(diff_rows)
        .child(
            h_flex()
                .flex_shrink_0()
                .justify_end()
                .items_center()
                .gap_2()
                .flex_wrap()
                .when(can_safe_pull, |el| {
                    el.child(
                        Button::new("modal-drift-safe-pull")
                            .secondary()
                            .with_size(Size::Small)
                            .icon(LucideIcon::ArrowDownToLine)
                            .label("安全拉取（git pull --ff-only）")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.safe_pull_external_spec_repo(cx);
                            })),
                    )
                })
                .when(has_default_branch_drift, |el| {
                    let btn = Button::new("modal-drift-sync-default-branch")
                        .primary()
                        .with_size(Size::Small)
                        .disabled(dirty_worktree)
                        .icon(LucideIcon::GitBranch)
                        .label("仅同步最新 proposal.md 并更新方案")
                        .tooltip(if dirty_worktree {
                            "本地规范仓存在未提交改动，已禁用覆盖同步；请先处理本地改动后再试"
                        } else {
                            "仅从远端默认分支检出最新 proposal.md 写入本地，并衔接方案增量更新"
                        });
                    el.child(btn.on_click(cx.listener(move |this, _, window, cx| {
                        if !dirty_worktree {
                            this.show_external_drift_diff_modal = false;
                            this.sync_proposal_from_default_branch_and_recompute(true, window, cx);
                        }
                    })))
                })
                .when_some(app.active_workspace_id, |el, ws_id| {
                    let choice = app.amend_explore_session_choice_for(ws_id);
                    el.child(render_board_session_selector(
                        "modal-drift-explore-session",
                        Size::Small,
                        app,
                        ws_id,
                        &choice,
                        |this, c, cx| {
                            this.set_amend_explore_session_choice(c, cx);
                        },
                        cx,
                    ))
                })
                .child(
                    Button::new("modal-drift-explore")
                        .secondary()
                        .with_size(Size::Small)
                        .icon(LucideIcon::Compass)
                        .label(if has_default_branch_drift {
                            "仅发起只读影响探索"
                        } else {
                            "发起只读影响探索"
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show_external_drift_diff_modal = false;
                            if let Some(ws_id) = this.active_workspace_id {
                                let choice = this.amend_explore_session_choice_for(ws_id);
                                this.trigger_external_drift_explore_with_choice(choice, window, cx);
                            } else {
                                this.start_external_drift_explore(window, cx);
                            }
                        })),
                )
                .when(is_drifted, |el| {
                    el.child(
                        Button::new("modal-drift-goto-design")
                            .secondary()
                            .with_size(Size::Small)
                            .label("前往 ② 方案增量同步")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_external_drift_diff_modal = false;
                                this.set_active_board_sub_view(crate::state::BoardSubView::Design);
                                this.switch_main_tab(crate::state::MainTab::Board, false, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("modal-drift-mark-synced")
                            .ghost()
                            .with_size(Size::Small)
                            .icon(LucideIcon::Check)
                            .label("标记方案已同步")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_external_drift_diff_modal = false;
                                this.confirm_mark_design_synced(cx);
                            })),
                    )
                })
                .child(
                    Button::new("modal-drift-recompute")
                        .with_size(Size::Small)
                        .when(!has_default_branch_drift, |b| b.primary())
                        .when(has_default_branch_drift, |b| b.secondary())
                        .icon(LucideIcon::Sparkles)
                        .label("同步业务仓并增量更新方案与任务")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show_external_drift_diff_modal = false;
                            this.trigger_incremental_design_recompute(window, cx);
                        })),
                )
                .child(
                    Button::new("modal-drift-close")
                        .ghost()
                        .with_size(Size::Small)
                        .label("关闭")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_external_drift_diff_modal = false;
                            cx.notify();
                        })),
                ),
        )
        .child(render_box_resize_grip(
            "external-drift",
            (840.0, 560.0),
            (580.0, 380.0),
            &theme,
            cx,
        ))
        .into_any_element()
}

/// 全量重新生成方案套件二次确认弹窗（提示覆写风险并要求显式确认）
fn render_full_regenerate_confirm_modal(
    app: &mut ArbiterApp,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let danger = tokens.danger.fg;
    let has_parallel_dev = app
        .active_workspace_id
        .is_some_and(|ws_id| app.has_active_parallel_dev(ws_id));
    let parallel_agent_note = app
        .active_board_apply_dispatch_state()
        .and_then(|d| d.target_agent.as_deref())
        .map(|a| format!("（@{a}）"))
        .unwrap_or_default();

    v_flex()
        .id("modal-full-regenerate-confirm-card")
        .relative()
        .occlude()
        .w(px(500.))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(danger.opacity(0.45))
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::TriangleAlert)
                                .size(px(16.))
                                .text_color(danger),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("确认全量重新生成方案套件？"),
                        ),
                )
                .child(
                    Button::new("modal-full-regen-close-x")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_full_regenerate_confirm_modal = false;
                            cx.notify();
                        })),
                ),
        )
        .child(
            v_flex()
                .p_3()
                .gap_1p5()
                .rounded_md()
                .bg(tokens.danger.bg)
                .border_1()
                .border_color(tokens.danger.border)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(danger)
                        .child("全量重新生成将覆盖并重置以下已有规划工件，且可能清除人工修改与任务勾选状态："),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.foreground)
                        .child("• design.md / overall-design.md（覆写既有技术方案）"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.foreground)
                        .child("• specs/（覆写重写协议增量规范）"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.foreground)
                        .child("• tasks.md（覆写任务拆解并清空已完成 [x] 勾选标记）"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.foreground)
                        .child("• test-plan.md（覆写自测计划）"),
                ),
        )
        .when(has_parallel_dev, |el| {
            el.child(
                h_flex()
                    .p_2p5()
                    .gap_2()
                    .items_start()
                    .rounded_md()
                    .bg(tokens.warning.bg)
                    .border_1()
                    .border_color(tokens.warning.border)
                    .child(
                        Icon::new(LucideIcon::TriangleAlert)
                            .size(px(14.))
                            .text_color(tokens.warning.fg),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tokens.warning.fg)
                            .child(format!(
                                "并发风险提醒：当前有并行开发正在进行{parallel_agent_note}，全量覆盖重生成将重写 tasks.md 并可能覆盖或冲突正在实施的任务进度，建议改用「增量更新方案」仅追加新任务。"
                            )),
                    ),
            )
        })
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("提示：若希望保留已完成任务进度并仅针对需求变化局部调整，请点击「取消」并使用「增量更新方案」。"),
        )
        .child(
            h_flex()
                .justify_end()
                .items_center()
                .gap_2()
                .child(
                    Button::new("modal-full-regen-cancel")
                        .secondary()
                        .with_size(Size::Small)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_full_regenerate_confirm_modal = false;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("modal-full-regen-confirm")
                        .danger()
                        .with_size(Size::Small)
                        .icon(LucideIcon::RotateCw)
                        .label("确认全量覆盖生成")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show_full_regenerate_confirm_modal = false;
                            this.dispatch_openspec_plan_bundle(window, cx);
                        })),
                ),
        )
        .into_any_element()
}

/// 强制清理 Worktree 二次确认弹窗（展示脏文件、未追踪文件、未推送提交与残留文件明细）
fn render_force_delete_ws_modal(
    app: &mut ArbiterApp,
    prompt: &ForceDeleteWorkspacePrompt,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let danger = tokens.danger.fg;
    let is_busy = app.busy_delete_ws.contains(&prompt.ws_id);

    let mut detail_sections = v_flex()
        .id("force-del-ws-detail-scroll")
        .max_h(px(280.))
        .overflow_y_scroll()
        .p_2p5()
        .gap_2()
        .rounded_md()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border);

    let render_file_group = |title: String, files: &[String], accent: Hsla| -> Div {
        let mut group = v_flex().gap_1().child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(accent)
                .child(title),
        );
        for f in files {
            group = group.child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .child(div().w(px(5.)).h(px(5.)).rounded_full().bg(accent))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.foreground)
                            .truncate()
                            .child(f.clone()),
                    ),
            );
        }
        group
    };

    let mut has_details = false;
    if prompt.unpushed_commits > 0 {
        has_details = true;
        detail_sections = detail_sections.child(
            h_flex()
                .px_2p5()
                .py_1p5()
                .gap_1p5()
                .items_center()
                .rounded_md()
                .bg(tokens.danger.bg)
                .border_1()
                .border_color(tokens.danger.border)
                .child(
                    Icon::new(LucideIcon::CircleAlert)
                        .size(px(13.))
                        .text_color(danger),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(danger)
                        .child(format!(
                            "存在 {} 个未推送本地提交（强制清理后本地分支指针将被移除）",
                            prompt.unpushed_commits
                        )),
                ),
        );
    }
    if !prompt.dirty_files.is_empty() {
        has_details = true;
        detail_sections = detail_sections.child(render_file_group(
            format!("未提交修改文件 ({})", prompt.dirty_files.len()),
            &prompt.dirty_files,
            tokens.warning.fg,
        ));
    }
    if !prompt.untracked_files.is_empty() {
        has_details = true;
        detail_sections = detail_sections.child(render_file_group(
            format!("未追踪文件 ({})", prompt.untracked_files.len()),
            &prompt.untracked_files,
            tokens.warning.fg,
        ));
    }
    if !prompt.leftover_files.is_empty() {
        has_details = true;
        detail_sections = detail_sections.child(render_file_group(
            format!("目录残留文件 ({})", prompt.leftover_files.len()),
            &prompt.leftover_files,
            tokens.info.fg,
        ));
    }
    if !has_details {
        detail_sections = detail_sections.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("检测到异常占用或目录残留，安全清理未能移除该 Worktree。"),
        );
    }

    v_flex()
        .id("modal-force-delete-ws-card")
        .relative()
        .occlude()
        .w(px(560.))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(danger.opacity(0.5))
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::TriangleAlert)
                                .size(px(18.))
                                .text_color(danger),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("确认强制清理 Worktree"),
                        ),
                )
                .child(
                    Button::new("force-del-ws-close")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .disabled(is_busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_force_delete_workspace(cx);
                        })),
                ),
        )
        .child(
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("受阻工作区："),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(theme.muted)
                                .font_family("Menlo")
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(prompt.ws_name.clone()),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(prompt.summary.clone()),
                ),
        )
        .child(detail_sections)
        .child(
            div()
                .px_2p5()
                .py_1p5()
                .rounded_md()
                .bg(tokens.danger.bg)
                .text_xs()
                .text_color(danger)
                .child("警告：强制清理将直接销毁上述 Worktree 目录、未提交/未追踪代码及关联本地分支，且不可撤销。"),
        )
        .child(
            h_flex()
                .pt_1()
                .gap_2()
                .justify_end()
                .child(
                    Button::new("force-del-ws-cancel")
                        .secondary()
                        .with_size(Size::Small)
                        .label("取消（保留代码）")
                        .disabled(is_busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_force_delete_workspace(cx);
                        })),
                )
                .child(
                    Button::new("force-del-ws-confirm")
                        .danger()
                        .with_size(Size::Small)
                        .icon(LucideIcon::Trash)
                        .label(if is_busy {
                            "强制清理中..."
                        } else {
                            "确认强制清理"
                        })
                        .disabled(is_busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_force_delete_workspace(cx);
                        })),
                ),
        )
        .into_any_element()
}

fn render_pending_specs_modal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let Some(pid) = app.pending_specs_modal_project_id else {
        return div().into_any_element();
    };
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let (w, h) = app.box_size("pending_specs", 680.0, 520.0);
    let proj_name = app
        .projects()
        .into_iter()
        .find(|p| p.id == pid)
        .map(|p| p.name)
        .unwrap_or_else(|| "当前项目".to_string());
    let pending_list = app
        .rail_pending_changes
        .get(&pid)
        .cloned()
        .unwrap_or_default();

    let raw_query = app.rail_pending_filter_input.read(cx).value().to_string();
    let query_terms: Vec<String> = raw_query
        .split_whitespace()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let has_query = !query_terms.is_empty();
    let filtered_pending: Vec<_> = pending_list
        .iter()
        .filter(|pitem| {
            if query_terms.is_empty() {
                return true;
            }
            let hay = format!(
                "{} {} {} {}",
                pitem.slug,
                pitem.source_label,
                pitem.source_branch.as_deref().unwrap_or(""),
                pitem.summary_hint
            )
            .to_ascii_lowercase();
            query_terms.iter().all(|t| hay.contains(t.as_str()))
        })
        .collect();

    let count_badge = if has_query {
        format!("{}/{}", filtered_pending.len(), pending_list.len())
    } else {
        format!("{}", pending_list.len())
    };
    let filter_clear = app.rail_pending_filter_input.clone();

    let mut list_box = v_flex()
        .id("pending-specs-modal-scroll")
        .flex_1()
        .min_h(px(140.))
        .overflow_y_scroll()
        .p_2()
        .gap_1()
        .rounded_lg()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border);

    if filtered_pending.is_empty() {
        list_box = list_box.child(
            v_flex()
                .flex_1()
                .py_10()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("未找到匹配的需求"),
                ),
        );
    } else {
        for (p_idx, pitem) in filtered_pending.into_iter().enumerate() {
            let p_slug = pitem.slug.clone();
            let p_branch = pitem.source_branch.clone();
            let branch_note = match p_branch.as_deref() {
                Some(b) => format!(" · 未合并分支: {b}（领单将自动基于此分支拉取）"),
                None => String::new(),
            };
            let p_slug_tip = if pitem.summary_hint.is_empty() {
                format!("{}（来源: {}{}）", pitem.slug, pitem.source_label, branch_note)
            } else {
                format!(
                    "{}（来源: {}{}）\n{}",
                    pitem.slug, pitem.source_label, branch_note, pitem.summary_hint
                )
            };

            let mut info_col = v_flex().flex_1().min_w(px(0.)).gap_0p5().child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(pitem.slug.clone()),
                    )
                    .when_some(p_branch.clone(), |el, b| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .max_w(px(180.))
                                .truncate()
                                .px_1p5()
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(theme.primary.opacity(0.12))
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.primary)
                                .child(b),
                        )
                    })
                    .when(p_branch.is_none(), |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .px_1p5()
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(theme.muted)
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(pitem.source_label.clone()),
                        )
                    }),
            );
            if !pitem.summary_hint.is_empty() {
                info_col = info_col.child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(pitem.summary_hint.clone()),
                );
            }

            list_box = list_box.child(
                h_flex()
                    .id(SharedString::from(format!("pending-modal-item-{p_idx}")))
                    .flex_shrink_0()
                    .px_2p5()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .rounded(px(6.))
                    .hover(|s| s.bg(tokens.row_hover))
                    .tooltip(move |window, cx| Tooltip::new(p_slug_tip.clone()).build(window, cx))
                    .child(info_col)
                    .child(
                        Button::new(SharedString::from(format!("pending-modal-launch-{p_idx}")))
                            .secondary()
                            .with_size(Size::XSmall)
                            .label("+ Worktree")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_launch_spec_worktree_modal(
                                    pid,
                                    Some(p_slug.clone()),
                                    p_branch.clone(),
                                    window,
                                    cx,
                                );
                            })),
                    ),
            );
        }
    }

    v_flex()
        .id("modal-pending-specs-card")
        .relative()
        .occlude()
        .overflow_hidden()
        .w(px(w))
        .h(px(h))
        .max_w(px(1100.))
        .max_h(px(780.))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::BookOpen)
                                .size(px(16.))
                                .text_color(ui_tokens::semantic_info(&theme)),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(format!("需求库 · {proj_name}")),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py(px(1.))
                                .rounded(px(5.))
                                .bg(theme.muted)
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(count_badge),
                        ),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            Button::new("modal-pending-specs-refresh")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::RefreshCw)
                                .label("刷新")
                                .disabled(app.rail_spec_scanning)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.refresh_rail_spec_overview_with_fetch(true, cx);
                                })),
                        )
                        .child(
                            Button::new("modal-pending-specs-close")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::X)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.pending_specs_modal_project_id = None;
                                    cx.notify();
                                })),
                        ),
                ),
        )
        .child(
            h_flex()
                .gap_1p5()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(Input::new(&app.rail_pending_filter_input)),
                )
                .when(!raw_query.trim().is_empty(), |el| {
                    el.child(
                        Button::new("modal-pending-specs-clear")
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
                }),
        )
        .child(list_box)
        .child(render_box_resize_grip(
            "pending_specs",
            (680.0, 520.0),
            (500.0, 360.0),
            &theme,
            cx,
        ))
        .into_any_element()
}

/// 横切「阶段交付弹窗」内嵌本地自检（命令检查 / 等待门禁 / 人工验收）折叠区
fn render_deliver_verify_fold(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    checks: &[FlowCheckItem],
    repo_names: &[String],
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = ui_tokens::UiTokens::from_theme(theme);
    let app_weak = cx.weak_entity();
    let expanded = app.deliver_modal_checks_expanded;
    let is_validating = app.busy_validate_ws.contains(&ws_id);
    let val_state = app.board_validate_reports.get(&ws_id).cloned();
    let cur_kind = app.check_new_kind;
    let cur_repo = app.check_new_repo.clone();

    let passed_checks = checks
        .iter()
        .filter(|c| c.status == FlowCheckStatus::Passed)
        .count();
    let failed_checks = checks
        .iter()
        .filter(|c| c.status == FlowCheckStatus::Failed)
        .count();
    let pending_checks = checks.len().saturating_sub(passed_checks + failed_checks);

    let header = h_flex()
        .id("deliver-verify-fold-toggle")
        .px_3()
        .py_2()
        .justify_between()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .on_click(cx.listener(|this, _, _, cx| {
            this.deliver_modal_checks_expanded = !this.deliver_modal_checks_expanded;
            cx.notify();
        }))
        .child(
            h_flex()
                .gap_1p5()
                .items_center()
                .flex_wrap()
                .child(
                    Icon::new(if expanded {
                        LucideIcon::ChevronDown
                    } else {
                        LucideIcon::ChevronRight
                    })
                    .size(px(14.))
                    .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("本地自检（命令检查 / 等待门禁 / 人工验收）"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(if failed_checks > 0 {
                            tokens.danger.fg
                        } else {
                            theme.muted_foreground
                        })
                        .child(format!(
                            "通过 {passed_checks} · 失败 {failed_checks} · 待运行 {pending_checks}"
                        )),
                )
                .when_some(val_state.as_ref(), |el, vs| {
                    let (lbl, tone) = if vs.stale {
                        ("规范校验待更新", &tokens.warning)
                    } else if vs.ok {
                        ("规范校验通过", &tokens.success)
                    } else {
                        ("规范校验未通过", &tokens.danger)
                    };
                    el.child(ui_tokens::status_pill(lbl, tone))
                }),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if expanded { "收起" } else { "展开" }),
        );

    let mut box_col = v_flex()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(ui_tokens::card_surface_bg(theme))
        .child(header);

    if !expanded {
        return box_col.into_any_element();
    }

    let add_bar = h_flex()
        .px_3()
        .py_2()
        .gap_2()
        .items_center()
        .flex_wrap()
        .border_t_1()
        .border_b_1()
        .border_color(theme.border)
        .child(
            Button::new("deliver-verify-kind-picker")
                .secondary()
                .with_size(Size::XSmall)
                .label(format!("{} ▾", cur_kind.label()))
                .dropdown_menu(move |menu, _, _| {
                    let w1 = app_weak.clone();
                    let w2 = app_weak.clone();
                    let w3 = app_weak.clone();
                    menu.item(
                        PopupMenuItem::new("命令检查 (编译/单测/Lint)")
                            .checked(cur_kind == FlowCheckKind::Command)
                            .on_click(move |_, _, cx| {
                                if let Some(ent) = w1.upgrade() {
                                    ent.update(cx, |this, cx| {
                                        this.check_new_kind = FlowCheckKind::Command;
                                        cx.notify();
                                    });
                                }
                            }),
                    )
                    .item(
                        PopupMenuItem::new("人工等待门禁 (如公共包合入构建)")
                            .checked(cur_kind == FlowCheckKind::WaitGate)
                            .on_click(move |_, _, cx| {
                                if let Some(ent) = w2.upgrade() {
                                    ent.update(cx, |this, cx| {
                                        this.check_new_kind = FlowCheckKind::WaitGate;
                                        cx.notify();
                                    });
                                }
                            }),
                    )
                    .item(
                        PopupMenuItem::new("人工验收项")
                            .checked(cur_kind == FlowCheckKind::Manual)
                            .on_click(move |_, _, cx| {
                                if let Some(ent) = w3.upgrade() {
                                    ent.update(cx, |this, cx| {
                                        this.check_new_kind = FlowCheckKind::Manual;
                                        cx.notify();
                                    });
                                }
                            }),
                    )
                }),
        )
        .when(!repo_names.is_empty(), |el| {
            let w_repo = cx.weak_entity();
            let rnames = repo_names.to_vec();
            let rlbl = cur_repo.clone().unwrap_or_else(|| "工作区根".to_string());
            el.child(
                Button::new("deliver-verify-repo-picker")
                    .secondary()
                    .with_size(Size::XSmall)
                    .label(format!("{rlbl} ▾"))
                    .dropdown_menu(move |mut menu, _, _| {
                        let w0 = w_repo.clone();
                        menu = menu.item(
                            PopupMenuItem::new("工作区根")
                                .checked(cur_repo.is_none())
                                .on_click(move |_, _, cx| {
                                    if let Some(ent) = w0.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.check_new_repo = None;
                                            cx.notify();
                                        });
                                    }
                                }),
                        );
                        for rn in &rnames {
                            let rn_c = rn.clone();
                            let w = w_repo.clone();
                            menu = menu.item(
                                PopupMenuItem::new(rn.clone())
                                    .checked(cur_repo.as_deref() == Some(rn.as_str()))
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = w.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.check_new_repo = Some(rn_c.clone());
                                                cx.notify();
                                            });
                                        }
                                    }),
                            );
                        }
                        menu
                    }),
            )
        })
        .child(div().w(px(170.)).child(Input::new(&app.check_new_name_input).small()))
        .when(cur_kind == FlowCheckKind::Command, |el| {
            el.child(
                div()
                    .flex_1()
                    .min_w(px(180.))
                    .child(Input::new(&app.check_new_cmd_input).small()),
            )
        })
        .child(
            Button::new("deliver-verify-add-btn")
                .primary()
                .with_size(Size::XSmall)
                .icon(LucideIcon::Plus)
                .label("添加检查项")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.board_add_check_from_ui(window, cx);
                })),
        )
        .child(
            Button::new("deliver-verify-run-openspec-val")
                .secondary()
                .with_size(Size::XSmall)
                .icon(LucideIcon::FileCheck)
                .label(if is_validating {
                    "校验中..."
                } else {
                    "OpenSpec 规范校验"
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !is_validating {
                        this.validate_openspec_action(cx);
                    }
                })),
        );

    box_col = box_col.child(add_bar);

    let mut list = v_flex().p_3().gap_2();
    if let Some(vs) = val_state.as_ref()
        && !vs.ok
        && !vs.report.trim().is_empty()
    {
        list = list.child(
            v_flex()
                .p_2()
                .gap_1()
                .rounded_md()
                .border_1()
                .border_color(tokens.danger.border)
                .bg(tokens.danger.bg)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.danger.fg)
                        .child("OpenSpec 规范校验失败明细"),
                )
                .child(
                    div()
                        .id("deliver-validate-err-scroll")
                        .max_h(px(120.))
                        .overflow_y_scroll()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.foreground)
                        .child(vs.report.clone()),
                ),
        );
    }

    if checks.is_empty() {
        list = list.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("暂无检查项；可按波次添加编译/单测命令（如 cargo check / cargo test）、人工等待门禁或人工验收项。"),
        );
    } else {
        for ck in checks {
            let cid_run = ck.id.clone();
            let cid_pass = ck.id.clone();
            let cid_fail = ck.id.clone();
            let cid_fix = ck.id.clone();
            let cid_del = ck.id.clone();
            let ck_run = ck.clone();
            let st_color = match ck.status {
                FlowCheckStatus::Passed => tokens.success.fg,
                FlowCheckStatus::Failed => tokens.danger.fg,
                FlowCheckStatus::Running => tokens.info.fg,
                FlowCheckStatus::Stale => tokens.warning.fg,
                FlowCheckStatus::Pending => theme.muted_foreground,
            };
            let is_running = app.running_check_ids.contains(&ck.id);
            let mut card = v_flex()
                .p_2p5()
                .gap_1p5()
                .rounded_md()
                .border_1()
                .border_color(if ck.status == FlowCheckStatus::Failed {
                    tokens.danger.fg.opacity(0.45)
                } else {
                    theme.border
                })
                .bg(theme.background)
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .flex_1()
                                .min_w(px(0.))
                                .child(div().w(px(7.)).h(px(7.)).rounded_full().bg(st_color))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child(format!("[{}] {}", ck.id, ck.name)),
                                )
                                .child(
                                    div()
                                        .px_1()
                                        .rounded(px(4.))
                                        .bg(theme.secondary)
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(ck.kind.label()),
                                )
                                .when_some(ck.repo_name.clone(), |el, rn| {
                                    el.child(
                                        div()
                                            .px_1()
                                            .rounded(px(4.))
                                            .bg(theme.primary.opacity(0.1))
                                            .font_family("Menlo")
                                            .text_xs()
                                            .text_color(theme.primary)
                                            .child(rn),
                                    )
                                })
                                .child(
                                    div()
                                        .px_1()
                                        .rounded(px(4.))
                                        .bg(st_color.opacity(0.14))
                                        .text_xs()
                                        .text_color(st_color)
                                        .child(ck.status.label()),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .when(ck.kind == FlowCheckKind::Command, |el| {
                                    el.child(
                                        Button::new(SharedString::from(format!(
                                            "deliver-ck-run-{cid_run}"
                                        )))
                                        .primary()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::Play)
                                        .label(if is_running { "运行中" } else { "运行" })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if !is_running {
                                                this.board_run_command_check(ck_run.clone(), cx);
                                            }
                                        })),
                                    )
                                })
                                .when(ck.kind != FlowCheckKind::Command, |el| {
                                    el.child(
                                        Button::new(SharedString::from(format!(
                                            "deliver-ck-pass-{cid_pass}"
                                        )))
                                        .primary()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::Check)
                                        .label("确认放行")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.board_toggle_manual_check(
                                                cid_pass.clone(),
                                                true,
                                                cx,
                                            );
                                        })),
                                    )
                                    .child(
                                        Button::new(SharedString::from(format!(
                                            "deliver-ck-fail-{cid_fail}"
                                        )))
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .label("标记阻断")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.board_toggle_manual_check(
                                                cid_fail.clone(),
                                                false,
                                                cx,
                                            );
                                        })),
                                    )
                                })
                                .when(ck.status == FlowCheckStatus::Failed, |el| {
                                    el.child(
                                        Button::new(SharedString::from(format!(
                                            "deliver-ck-fix-{cid_fix}"
                                        )))
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::Sparkles)
                                        .label("派给实现修复")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.board_dispatch_check_fix(
                                                cid_fix.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                    )
                                })
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "deliver-ck-del-{cid_del}"
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Trash)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.board_remove_check(cid_del.clone(), cx);
                                    })),
                                ),
                        ),
                );
            if !ck.command.is_empty() {
                card = card.child(
                    div()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("$ {}", ck.command)),
                );
            }
            if !ck.output_tail.trim().is_empty() {
                card = card.child(
                    div()
                        .p_2()
                        .rounded_sm()
                        .bg(ui_tokens::card_surface_bg(theme))
                        .border_1()
                        .border_color(theme.border)
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(ck.output_tail.clone()),
                );
            }
            list = list.child(card);
        }
    }

    box_col.child(list).into_any_element()
}

/// 渲染横切「阶段交付弹窗」（按阶段作用域预选仓库、内嵌本地自检、提交/推送/拉取/合并）
fn render_deliver_modal(
    app: &mut ArbiterApp,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let (w, h) = app.box_size("deliver-modal", 860.0, 620.0);
    let scope = app.deliver_modal_scope;
    let mut repos: Vec<DeliverRepoSummary> = app.collect_deliver_repo_summaries(scope);
    repos.sort_by_key(|r| (!r.recommended_for_scope, r.dirty_cnt == 0 && r.ahead == 0));

    let pending_repo_cnt = repos
        .iter()
        .filter(|r| r.dirty_cnt > 0 || r.ahead > 0)
        .count();
    let total_behind: usize = repos.iter().map(|r| r.behind).sum();
    let total_ahead: usize = repos.iter().map(|r| r.ahead).sum();
    let selected_dirty_targets: Vec<(String, PathBuf)> = repos
        .iter()
        .filter(|r| {
            r.dirty_cnt > 0
                && app.deliver_selected_repos.contains(&r.repo_name)
                && !app.busy_git_repos.contains(&r.repo_name)
        })
        .map(|r| (r.repo_name.clone(), r.repo_path.clone()))
        .collect();
    let selected_cnt = repos
        .iter()
        .filter(|r| app.deliver_selected_repos.contains(&r.repo_name))
        .count();

    let ws_id_opt = app.active_workspace_id;
    let active_slug = ws_id_opt.and_then(|ws_id| {
        let cfg = app.hub.workspace_flow_config(ws_id);
        (cfg.mode != FlowMode::Scratch)
            .then_some(cfg.active_change)
            .flatten()
    });
    let checks = ws_id_opt
        .map(|ws_id| app.hub.flow_checks(ws_id))
        .unwrap_or_default();
    let repo_names: Vec<String> = repos.iter().map(|r| r.repo_name.clone()).collect();
    let open_bug_cnt = ws_id_opt
        .map(|ws_id| {
            app.hub
                .flow_bugs(ws_id)
                .0
                .iter()
                .filter(|b| b.closed_at.is_none())
                .count()
        })
        .unwrap_or(0);
    let busy_git_repos = app.busy_git_repos.clone();
    let git_busy_label = app.git_busy_label.clone();

    let scope_tabs = [
        DeliverScope::Requirement,
        DeliverScope::Design,
        DeliverScope::Tasks,
        DeliverScope::All,
    ];
    let mut scope_bar = h_flex()
        .px_3()
        .py_2()
        .justify_between()
        .items_center()
        .gap_2()
        .flex_wrap()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(ui_tokens::card_surface_bg(&theme));

    let mut scope_pills = h_flex().gap_1p5().items_center().flex_wrap();
    for (idx, sc) in scope_tabs.into_iter().enumerate() {
        let active = scope == sc;
        let btn = Button::new(SharedString::from(format!("deliver-scope-{idx}")))
            .with_size(Size::XSmall)
            .label(sc.label());
        let btn = if active {
            btn.primary()
        } else {
            btn.secondary()
        };
        scope_pills = scope_pills.child(btn.on_click(cx.listener(move |this, _, _, cx| {
            this.set_deliver_modal_scope(sc, cx);
        })));
    }

    scope_bar = scope_bar.child(scope_pills).child(
        h_flex()
            .gap_1p5()
            .items_center()
            .flex_wrap()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("已勾选 {selected_cnt}/{} 仓", repos.len())),
            )
            .when(total_behind > 0, |el| {
                el.child(
                    Button::new("deliver-pull-all")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::ArrowDownToLine)
                        .label(format!("拉取全部 (↓{total_behind})"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pull_workspace_repos(None, cx);
                        })),
                )
            })
            .when(total_ahead > 0, |el| {
                el.child(
                    Button::new("deliver-push-all")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::ArrowUpFromLine)
                        .label(format!("推送全部 (↑{total_ahead})"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.push_workspace_repos(None, cx);
                        })),
                )
            }),
    );

    let mut scroll = v_flex()
        .id("deliver-modal-scroll")
        .flex_1()
        .min_h(px(180.))
        .overflow_y_scroll()
        .gap_2p5();

    if matches!(scope, DeliverScope::Tasks | DeliverScope::All)
        && let Some(ws_id) = ws_id_opt
    {
        scroll = scroll.child(render_deliver_verify_fold(
            app,
            ws_id,
            &checks,
            &repo_names,
            &theme,
            cx,
        ));
    }

    if repos.is_empty() {
        scroll = scroll.child(ui_tokens::empty_state_view(
            LucideIcon::GitCommitHorizontal,
            "当前工作区无待交付仓库",
            "当工作区或挂载子仓存在代码与文档改动时，可在此按阶段上下文生成说明并提交推送。",
            &theme,
        ));
    } else {
        for r in &repos {
            let is_selected = app.deliver_selected_repos.contains(&r.repo_name);
            let busy_this = busy_git_repos.contains(&r.repo_name);
            let rname_toggle = r.repo_name.clone();
            let rname_gen = r.repo_name.clone();
            let rname_commit = r.repo_name.clone();
            let rpath_commit = r.repo_path.clone();
            let rname_push = r.repo_name.clone();
            let rpath_push = r.repo_path.clone();
            let rname_push_only = r.repo_name.clone();
            let rname_pull = r.repo_name.clone();
            let rname_merge = r.repo_name.clone();

            let mut header_badges = h_flex().gap_1p5().items_center().flex_wrap();
            if r.recommended_for_scope {
                header_badges =
                    header_badges.child(ui_tokens::status_pill("本阶段推荐", &tokens.info));
            }
            if r.dirty_cnt > 0 {
                header_badges = header_badges.child(ui_tokens::status_pill(
                    format!("未提交 {}", r.dirty_cnt),
                    &tokens.warning,
                ));
            }
            if r.ahead > 0 {
                header_badges = header_badges.child(ui_tokens::status_pill(
                    format!("待推送 ↑{}", r.ahead),
                    &tokens.info,
                ));
            }
            if r.behind > 0 {
                header_badges = header_badges.child(ui_tokens::status_pill(
                    format!("落后 ↓{}", r.behind),
                    &tokens.warning,
                ));
            }
            if r.dirty_cnt == 0 && r.ahead == 0 && r.behind == 0 {
                header_badges =
                    header_badges.child(ui_tokens::status_pill("已干净同步", &tokens.success));
            }
            header_badges = header_badges.child(
                Button::new(SharedString::from(format!("deliver-diff-{}", r.repo_name)))
                    .ghost()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::FileDiff)
                    .label("查看 Diff")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.code_sub_mode = CodeSubMode::Changes;
                        this.close_deliver_modal(cx);
                        this.switch_main_tab(MainTab::Code, false, cx);
                    })),
            );

            let mut card = v_flex()
                .p_3()
                .gap_2()
                .rounded_lg()
                .border_1()
                .border_color(if is_selected {
                    theme.primary.opacity(0.45)
                } else if r.recommended_for_scope {
                    tokens.info.border
                } else {
                    theme.border
                })
                .bg(ui_tokens::card_surface_bg(&theme))
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "deliver-select-{}",
                                            r.repo_name
                                        )))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.toggle_deliver_repo_selected(&rname_toggle, cx);
                                        }))
                                        .child(render_modern_checkbox(is_selected, &theme)),
                                )
                                .child(
                                    Icon::new(if r.is_spec_hub {
                                        LucideIcon::BookOpen
                                    } else {
                                        LucideIcon::FolderGit2
                                    })
                                    .size(px(14.))
                                    .text_color(theme.primary),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child(if r.is_spec_hub {
                                            format!("{}（需求总仓）", r.repo_name)
                                        } else {
                                            r.repo_name.clone()
                                        }),
                                )
                                .child(
                                    div()
                                        .px_1p5()
                                        .rounded(px(4.))
                                        .bg(theme.secondary)
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(r.branch.clone()),
                                ),
                        )
                        .child(header_badges),
                );

            if !r.changed_files.is_empty() {
                let preview_max = 5usize;
                let extra = r.changed_files.len().saturating_sub(preview_max);
                let mut files_row = h_flex().gap_1p5().items_center().flex_wrap();
                for f in r.changed_files.iter().take(preview_max) {
                    files_row = files_row.child(
                        div()
                            .px_1p5()
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(theme.background)
                            .border_1()
                            .border_color(theme.border)
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(f.clone()),
                    );
                }
                if extra > 0 {
                    files_row = files_row.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("+{extra} 个文件")),
                    );
                }
                card = card.child(files_row);
            }

            if r.dirty_cnt > 0 {
                let input = app.ensure_deliver_commit_input(&r.repo_name, window, cx);
                card = card.child(Input::new(&input).small()).child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            Button::new(SharedString::from(format!("deliver-gen-{}", r.repo_name)))
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Sparkles)
                                .label("AI/模板生成提交说明")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.generate_deliver_commit_msg(
                                        &rname_gen, scope, window, cx,
                                    );
                                })),
                        )
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .flex_wrap()
                                .when(r.behind > 0, |el| {
                                    let rn_pull = rname_pull.clone();
                                    el.child(
                                        Button::new(SharedString::from(format!(
                                            "deliver-pull-dirty-{}",
                                            r.repo_name
                                        )))
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::ArrowDownToLine)
                                        .label(format!("拉取 (↓{})", r.behind))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.pull_workspace_repos(Some(rn_pull.clone()), cx);
                                        })),
                                    )
                                })
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "deliver-merge-{}",
                                        r.repo_name
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::GitMerge)
                                    .label("合并/分支…")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_git_ops_modal(Some(rname_merge.clone()), cx);
                                    })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "deliver-commit-only-{}",
                                        r.repo_name
                                    )))
                                    .secondary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::GitCommitHorizontal)
                                    .label(if busy_this { "处理中..." } else { "仅提交" })
                                    .disabled(busy_this)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if !busy_this {
                                            this.ship_commit_repo(
                                                rname_commit.clone(),
                                                rpath_commit.clone(),
                                                false,
                                                window,
                                                cx,
                                            );
                                        }
                                    })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "deliver-commit-push-{}",
                                        r.repo_name
                                    )))
                                    .primary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::ArrowUpFromLine)
                                    .label(if busy_this {
                                        "处理中..."
                                    } else {
                                        "提交并推送"
                                    })
                                    .disabled(busy_this)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if !busy_this {
                                            this.ship_commit_repo(
                                                rname_push.clone(),
                                                rpath_push.clone(),
                                                true,
                                                window,
                                                cx,
                                            );
                                        }
                                    })),
                                ),
                        ),
                );
            } else {
                card = card.child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(if r.ahead > 0 {
                                    format!(
                                        "工作树无未提交改动，有 {} 个本地提交待推送至远端分支",
                                        r.ahead
                                    )
                                } else {
                                    "工作树已干净，无待提交/待推送变更".to_string()
                                }),
                        )
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .when(r.behind > 0, |el| {
                                    let rn_pull = rname_pull.clone();
                                    el.child(
                                        Button::new(SharedString::from(format!(
                                            "deliver-pull-clean-{}",
                                            r.repo_name
                                        )))
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::ArrowDownToLine)
                                        .label(format!("拉取 (↓{})", r.behind))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.pull_workspace_repos(Some(rn_pull.clone()), cx);
                                        })),
                                    )
                                })
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "deliver-merge-clean-{}",
                                        r.repo_name
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::GitMerge)
                                    .label("合并/分支…")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_git_ops_modal(Some(rname_merge.clone()), cx);
                                    })),
                                )
                                .when(r.ahead > 0, |el| {
                                    el.child(
                                        Button::new(SharedString::from(format!(
                                            "deliver-push-only-{}",
                                            r.repo_name
                                        )))
                                        .primary()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::ArrowUpFromLine)
                                        .label(format!("推送分支 (↑{})", r.ahead))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.push_workspace_repos(
                                                Some(rname_push_only.clone()),
                                                cx,
                                            );
                                        })),
                                    )
                                }),
                        ),
                );
            }

            scroll = scroll.child(card);
        }
    }

    let selected_dirty_cnt = selected_dirty_targets.len();

    v_flex()
        .id("modal-deliver-card")
        .relative()
        .occlude()
        .overflow_hidden()
        .w(px(w))
        .h(px(h))
        .max_w(px(1140.))
        .max_h(px(820.))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .child(
                            Icon::new(LucideIcon::GitCommitHorizontal)
                                .size(px(16.))
                                .text_color(theme.primary),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("阶段交付"),
                        )
                        .when_some(active_slug, |el, chg| {
                            el.child(ui_tokens::status_pill(chg, &tokens.info))
                        })
                        .child(ui_tokens::status_pill(
                            if pending_repo_cnt > 0 {
                                format!("{pending_repo_cnt} 仓待交付")
                            } else {
                                "全部仓库已干净".to_string()
                            },
                            if pending_repo_cnt > 0 {
                                &tokens.warning
                            } else {
                                &tokens.success
                            },
                        ))
                        .when(open_bug_cnt > 0, |el| {
                            el.child(ui_tokens::status_pill(
                                format!("未关闭 Bug {open_bug_cnt}"),
                                &tokens.warning,
                            ))
                        }),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(
                            Button::new("deliver-modal-branches")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::GitBranch)
                                .label("分支管理…")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_git_ops_modal(None, cx);
                                })),
                        )
                        .child(
                            Button::new("deliver-modal-refresh")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::RefreshCw)
                                .label("刷新状态")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.refresh_diffs(cx);
                                })),
                        )
                        .child(
                            Button::new("deliver-modal-close-x")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::X)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.close_deliver_modal(cx);
                                })),
                        ),
                ),
        )
        .child(scope_bar)
        .child(scroll)
        .child(
            h_flex()
                .pt_1()
                .justify_between()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(
                            git_busy_label
                                .unwrap_or_else(|| "按当前阶段作用域提交或推送后可随时返回继续迭代。".to_string()),
                        ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .when(selected_dirty_cnt > 0, |el| {
                            let targets = selected_dirty_targets.clone();
                            el.child(
                                Button::new("deliver-commit-push-selected")
                                    .secondary()
                                    .with_size(Size::Small)
                                    .icon(LucideIcon::ArrowUpFromLine)
                                    .label(format!("提交并推送已选 ({selected_dirty_cnt})"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        for (rn, rp) in &targets {
                                            this.ship_commit_repo(
                                                rn.clone(),
                                                rp.clone(),
                                                true,
                                                window,
                                                cx,
                                            );
                                        }
                                    })),
                            )
                        })
                        .child(
                            Button::new("deliver-modal-close")
                                .secondary()
                                .with_size(Size::Small)
                                .label("关闭")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.close_deliver_modal(cx);
                                })),
                        )
                        .child(
                            Button::new("deliver-modal-goto-archive")
                                .primary()
                                .with_size(Size::Small)
                                .icon(LucideIcon::Archive)
                                .label("前往独立归档收尾")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_archive_modal(cx);
                                })),
                        ),
                ),
        )
        .child(render_box_resize_grip(
            "deliver-modal",
            (860.0, 620.0),
            (620.0, 420.0),
            &theme,
            cx,
        ))
        .into_any_element()
}

/// 渲染独立「归档收尾弹窗」（完结总览 / OpenSpec 归档 & 知识沉淀 / 归档 MR / Worktree 清理与不可逆边界保护）
fn render_archive_modal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let (w, h) = app.box_size("archive-modal", 860.0, 640.0);

    let Some(ws) = app.active_workspace() else {
        return v_flex()
            .id("modal-archive-empty-card")
            .relative()
            .occlude()
            .w(px(480.))
            .p_5()
            .gap_3()
            .rounded_xl()
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .shadow_xl()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("归档收尾"),
                    )
                    .child(
                        Button::new("archive-empty-close-x")
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::X)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_archive_modal(cx);
                            })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("请先在左侧选择一个工作区后再执行归档收尾。"),
            )
            .child(
                h_flex().justify_end().child(
                    Button::new("archive-empty-close")
                        .secondary()
                        .with_size(Size::Small)
                        .label("关闭")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_archive_modal(cx);
                        })),
                ),
            )
            .into_any_element();
    };
    let Some(proj) = app.active_project() else {
        return div().into_any_element();
    };

    let ws_id = ws.id;
    let pid_del = proj.id;
    let wid_del = ws.id;
    let ws_is_wt = ws.is_worktree();
    let cfg = app.hub.workspace_flow_config(ws_id);
    let tasks: Vec<FlowTask> = app.active_flow_tasks(ws_id);
    let checks = app.hub.flow_checks(ws_id);
    let rows = app.collect_deliver_repo_summaries(DeliverScope::All);

    let total_tasks = tasks.len();
    let done_cnt = tasks
        .iter()
        .filter(|t| t.status == SwarmTaskStatus::Done)
        .count();
    let review_cnt = tasks
        .iter()
        .filter(|t| t.status == SwarmTaskStatus::Review)
        .count();
    let doing_cnt = tasks
        .iter()
        .filter(|t| t.status == SwarmTaskStatus::Doing)
        .count();
    let todo_cnt = tasks
        .iter()
        .filter(|t| t.status == SwarmTaskStatus::Todo)
        .count();
    let unfinished_cnt = total_tasks.saturating_sub(done_cnt);
    let completion_pct = if total_tasks == 0 {
        100
    } else {
        (done_cnt * 100) / total_tasks
    };

    let passed_checks = checks
        .iter()
        .filter(|c| c.status == FlowCheckStatus::Passed)
        .count();
    let failed_checks = checks
        .iter()
        .filter(|c| c.status == FlowCheckStatus::Failed)
        .count();
    let pending_checks = checks.len().saturating_sub(passed_checks + failed_checks);
    let val_state = app.board_validate_reports.get(&ws_id).cloned();

    let has_active_change = cfg.mode != FlowMode::Scratch && cfg.active_change.is_some();
    let slug = if has_active_change {
        cfg.active_change
            .clone()
            .or_else(|| ws.worktree_spec().and_then(|s| s.change_slug.clone()))
    } else {
        None
    };

    let is_multi_spec_archive = has_active_change
        && (rows
            .iter()
            .filter(|r| r.spec_change_dir_name.is_some())
            .count()
            > 1
            || ws.worktree_spec().is_some_and(|s| {
                !s.business_repos().is_empty() && s.mounted_repos.iter().any(|r| r.is_spec_hub)
            }));

    let busy_arch = app.busy_archive_ws.contains(&ws_id);
    let busy_del = app.busy_delete_ws.contains(&ws_id);
    let busy_git_repos = app.busy_git_repos.clone();
    let last_archive_report = app.last_archive_report.clone();
    let irreversible = app.has_executed_irreversible_archive_action()
        || app.archive_modal_confirm_step == ArchiveConfirmStep::ArchivedPushed;
    let can_rollback_to_tasks =
        app.archive_modal_confirm_step == ArchiveConfirmStep::Overview && !irreversible;

    let dirty_repo_cnt = rows.iter().filter(|r| r.dirty_cnt > 0).count();
    let ahead_repo_cnt = rows.iter().filter(|r| r.ahead > 0).count();
    let pending_repo_cnt = rows
        .iter()
        .filter(|r| r.dirty_cnt > 0 || r.ahead > 0)
        .count();

    let mut scroll = v_flex()
        .id("archive-modal-scroll")
        .flex_1()
        .min_h(px(200.))
        .overflow_y_scroll()
        .gap_3();

    // Step 1：完结总览
    let mut step1_card = v_flex()
        .p_3()
        .gap_2()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(ui_tokens::card_surface_bg(&theme))
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("Step 1 · 完结总览"),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .flex_wrap()
                        .child(ui_tokens::status_pill(
                            format!("任务完成率: {done_cnt}/{total_tasks} ({completion_pct}%)"),
                            if unfinished_cnt == 0 {
                                &tokens.success
                            } else {
                                &tokens.warning
                            },
                        ))
                        .child(ui_tokens::status_pill(
                            format!("自检: {passed_checks} 通过 / {failed_checks} 失败 / {pending_checks} 待运行"),
                            if failed_checks > 0 {
                                &tokens.danger
                            } else if pending_checks > 0 {
                                &tokens.warning
                            } else {
                                &tokens.success
                            },
                        ))
                        .when_some(val_state.as_ref(), |el, vs| {
                            let (lbl, tone) = if vs.stale {
                                ("规范校验待更新", &tokens.warning)
                            } else if vs.ok {
                                ("规范校验通过", &tokens.success)
                            } else {
                                ("规范校验未通过", &tokens.danger)
                            };
                            el.child(ui_tokens::status_pill(lbl, tone))
                        }),
                ),
        );

    if unfinished_cnt > 0 || failed_checks > 0 || dirty_repo_cnt > 0 {
        let mut reminders = Vec::new();
        if review_cnt > 0 || doing_cnt > 0 || todo_cnt > 0 {
            reminders.push(format!(
                "任务提醒：待审查 (Review) {review_cnt} 项、进行中 (Doing) {doing_cnt} 项、待办 {todo_cnt} 项"
            ));
        }
        if failed_checks > 0 {
            reminders.push(format!("自检提醒：存在 {failed_checks} 项未通过的本地自检"));
        }
        if dirty_repo_cnt > 0 {
            reminders.push(format!(
                "代码提醒：尚有 {dirty_repo_cnt} 个仓库存在未提交改动，建议先在阶段交付中提交后再归档"
            ));
        }
        step1_card = step1_card.child(
            h_flex()
                .p_2()
                .justify_between()
                .items_center()
                .gap_2()
                .flex_wrap()
                .rounded_md()
                .border_1()
                .border_color(tokens.warning.border)
                .bg(tokens.warning.bg)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_xs()
                        .text_color(tokens.warning.fg)
                        .child(reminders.join("；")),
                )
                .when(dirty_repo_cnt > 0, |el| {
                    el.child(
                        Button::new("archive-step1-goto-deliver")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::GitCommitHorizontal)
                            .label("前往阶段交付提交")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_deliver_modal(DeliverScope::Tasks, cx);
                            })),
                    )
                }),
        );
    } else {
        step1_card = step1_card.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("全部任务已完成且无失败自检，可继续执行 OpenSpec 归档、推送/MR 与工作区清理。"),
        );
    }
    let (archive_bugs, _) = app.hub.flow_bugs(ws_id);
    let open_bug_cnt = archive_bugs.iter().filter(|b| b.closed_at.is_none()).count();
    let unsynced_bug_ids: Vec<String> = archive_bugs
        .iter()
        .filter(|b| b.closed_at.is_none() && b.revision_pending)
        .map(|b| b.id.to_string())
        .collect();
    if open_bug_cnt > 0 || !unsynced_bug_ids.is_empty() {
        let mut hints = Vec::new();
        if open_bug_cnt > 0 {
            hints.push(format!("尚有 {open_bug_cnt} 个未关闭 Bug"));
        }
        if !unsynced_bug_ids.is_empty() {
            hints.push(format!(
                "方案缺陷（BUG-{}）对应的方案/需求文档尚未同步修订",
                unsynced_bug_ids.join("/")
            ));
        }
        step1_card = step1_card.child(
            div()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(tokens.warning.border)
                .bg(tokens.warning.bg)
                .text_xs()
                .text_color(tokens.warning.fg)
                .child(format!("软提示（不阻断归档）：{}", hints.join("；"))),
        );
    }
    scroll = scroll.child(step1_card);

    // Step 2：OpenSpec 归档 & 知识沉淀
    let archive_targets: Vec<(String, PathBuf, String, bool)> = rows
        .iter()
        .filter_map(|r| {
            r.spec_change_dir_name.as_ref().map(|dir_name| {
                (
                    r.repo_name.clone(),
                    r.repo_path.clone(),
                    dir_name.clone(),
                    r.is_spec_hub,
                )
            })
        })
        .collect();

    let mut step2_card = v_flex()
        .p_3()
        .gap_2()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(ui_tokens::card_surface_bg(&theme))
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_1()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .flex_wrap()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child("Step 2 · OpenSpec 归档 & 知识沉淀"),
                                )
                                .when_some(slug.clone(), |el, chg| {
                                    el.child(ui_tokens::status_pill(chg, &tokens.info))
                                }),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(if !has_active_change && last_archive_report.is_none() {
                                    "当前工作区未绑定活跃 OpenSpec 变更（可直接执行下方分支推送或 Worktree 清理）。"
                                } else if is_multi_spec_archive {
                                    "按「业务子仓 → 需求总仓 (SpecHub)」顺序拉取合并主分支，创建 openspec-archive/<原分支>、沉淀本仓 openspec/knowledge/ 知识文档并推送创建 MR。"
                                } else {
                                    "自动拉取合并主分支，创建 openspec-archive/<原分支>、沉淀本仓 openspec/knowledge/ 知识文档并推送创建 MR。"
                                }),
                        )
                        .when(!archive_targets.is_empty(), |el| {
                            let mut pills = h_flex().gap_1p5().items_center().flex_wrap().child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("归档目标:"),
                            );
                            for (rname, _, dir_name, is_hub) in &archive_targets {
                                let label = if *is_hub {
                                    format!("{rname} (总仓)")
                                } else if slug.as_deref() != Some(dir_name.as_str()) {
                                    format!("{rname} · {dir_name}")
                                } else {
                                    rname.clone()
                                };
                                pills = pills.child(
                                    div()
                                        .px_1p5()
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(theme.secondary)
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(theme.foreground)
                                        .child(label),
                                );
                            }
                            el.child(pills)
                        }),
                )
                .when(has_active_change, |el| {
                    el.child(
                        Button::new("archive-step2-run-all")
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Archive)
                            .label(if busy_arch {
                                "归档中..."
                            } else if is_multi_spec_archive {
                                "一键归档（子仓 → 总仓）"
                            } else {
                                "归档当前 Spec"
                            })
                            .disabled(busy_arch)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !busy_arch {
                                    this.ship_archive_workspace_specs(cx);
                                }
                            })),
                    )
                }),
        );

    if archive_targets.len() > 1 && has_active_change {
        let mut single_row = h_flex().gap_1p5().items_center().flex_wrap().child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("按仓单独归档:"),
        );
        for (rname, rpath, dir_name, is_hub) in &archive_targets {
            if *is_hub {
                continue;
            }
            let rn_c = rname.clone();
            let rp_c = rpath.clone();
            let dir_c = dir_name.clone();
            let repo_busy = busy_git_repos.contains(rname);
            single_row = single_row.child(
                Button::new(SharedString::from(format!("archive-single-{rname}")))
                    .secondary()
                    .with_size(Size::XSmall)
                    .label(if repo_busy {
                        format!("{rname} 归档中...")
                    } else {
                        format!("仅归档 {rname}")
                    })
                    .disabled(repo_busy || busy_arch)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.ship_archive_repo_spec(rn_c.clone(), rp_c.clone(), dir_c.clone(), cx);
                    })),
            );
        }
        step2_card = step2_card.child(single_row);
    }

    if let Some(rep) = &last_archive_report {
        let overall_color = if rep.all_ok {
            tokens.success.fg
        } else {
            tokens.danger.fg
        };
        let is_missing_baseline_spec_err = !rep.all_ok
            && rep.results.iter().any(|item| {
                !item.ok
                    && (item.message.contains("target spec does not exist")
                        || item.message.contains("only ADDED requirements")
                        || (item.message.contains("MODIFIED")
                            && item.message.contains("existing spec")))
            });
        let mut rep_list = v_flex()
            .p_2p5()
            .gap_1p5()
            .rounded_md()
            .border_1()
            .border_color(overall_color.opacity(0.35))
            .bg(if rep.all_ok {
                theme.background
            } else {
                tokens.danger.bg
            })
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(overall_color)
                    .child(if rep.all_ok {
                        "归档全部成功"
                    } else {
                        "部分仓库归档失败，后续仓库与总仓已保护性中止"
                    }),
            );

        for item in &rep.results {
            let st_color = if item.ok {
                tokens.success.fg
            } else {
                tokens.danger.fg
            };
            rep_list = rep_list.child(
                v_flex()
                    .p_2()
                    .gap_1()
                    .rounded_sm()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py(px(1.))
                                            .rounded_sm()
                                            .bg(st_color.opacity(0.14))
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(st_color)
                                            .child(if item.ok { "成功" } else { "失败" }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child(if item.is_spec_hub {
                                                format!("{} (总仓)", item.repo_name)
                                            } else {
                                                item.repo_name.clone()
                                            }),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .flex_wrap()
                                    .when_some(item.archive_branch.clone(), |el, abr| {
                                        el.child(ui_tokens::status_pill(abr, &tokens.info))
                                    })
                                    .when_some(item.knowledge_path.clone(), |el, kpath| {
                                        el.child(
                                            div()
                                                .px_1p5()
                                                .py(px(1.))
                                                .rounded_sm()
                                                .bg(theme.secondary)
                                                .font_family("Menlo")
                                                .text_xs()
                                                .text_color(theme.foreground)
                                                .child(kpath),
                                        )
                                    })
                                    .when_some(item.mr_url.clone(), |el, url| {
                                        let url_open = url.clone();
                                        el.child(
                                            Button::new(SharedString::from(format!(
                                                "archive-open-mr-{}",
                                                item.repo_name
                                            )))
                                            .secondary()
                                            .with_size(Size::XSmall)
                                            .icon(LucideIcon::ExternalLink)
                                            .label("打开 MR 确认合并")
                                            .tooltip(url)
                                            .on_click(move |_, _, cx| {
                                                cx.open_url(&url_open);
                                            }),
                                        )
                                    })
                                    .child(
                                        div()
                                            .font_family("Menlo")
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(item.change_dir_name.clone()),
                                    ),
                            ),
                    )
                    .when(!item.message.trim().is_empty(), |el| {
                        el.child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(if item.ok {
                                    theme.muted_foreground
                                } else {
                                    tokens.danger.fg
                                })
                                .child(item.message.clone()),
                        )
                    }),
            );
        }

        if !rep.all_ok {
            for r in &rows {
                if let Some(dir_name) = &r.spec_change_dir_name
                    && !rep.results.iter().any(|res| res.repo_name == r.repo_name)
                {
                    rep_list = rep_list.child(
                        h_flex()
                            .p_2()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .rounded_sm()
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.background)
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py(px(1.))
                                            .rounded_sm()
                                            .bg(tokens.warning.bg)
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(tokens.warning.fg)
                                            .child("已跳过"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.foreground)
                                            .child(if r.is_spec_hub {
                                                format!("{} (总仓)", r.repo_name)
                                            } else {
                                                r.repo_name.clone()
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(dir_name.clone()),
                            ),
                    );
                }
            }
        }

        if !rep.all_ok && has_active_change {
            let hint_text = if is_missing_baseline_spec_err {
                "原因：目标规范仓中尚未建立对应的基线 specs/ 文件，而变更内包含 MODIFIED/REMOVED 片段；可先补齐基线规范，或点击右侧「跳过 Specs 归档」仅归档变更目录。"
            } else {
                "若确定无需同步 specs/ 增量，可尝试「跳过 Specs 归档 (--skip-specs)」直接完成变更归档。"
            };
            rep_list = rep_list.child(
                h_flex()
                    .pt_1()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(hint_text),
                    )
                    .child(
                        Button::new("archive-step2-skip-specs")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Archive)
                            .label(if busy_arch {
                                "归档中..."
                            } else {
                                "跳过 Specs 归档 (--skip-specs)"
                            })
                            .disabled(busy_arch)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !busy_arch {
                                    this.ship_archive_workspace_specs_ex(true, cx);
                                }
                            })),
                    ),
            );
        }

        step2_card = step2_card.child(rep_list);
    }
    scroll = scroll.child(step2_card);

    // Step 3：归档分支推送 / MR
    let mut step3_card = v_flex()
        .p_3()
        .gap_2()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(ui_tokens::card_surface_bg(&theme))
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("Step 3 · 归档分支推送与 MR"),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .when(ahead_repo_cnt > 0, |el| {
                            el.child(
                                Button::new("archive-step3-push-all")
                                    .primary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::ArrowUpFromLine)
                                    .label(format!("推送全部待推送仓 ({ahead_repo_cnt})"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.push_workspace_repos(None, cx);
                                    })),
                            )
                        })
                        .child(
                            Button::new("archive-step3-git-ops")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::GitBranch)
                                .label("分支管理 / 合并…")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_git_ops_modal(None, cx);
                                })),
                        ),
                ),
        );

    if rows.is_empty() {
        step3_card = step3_card.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("当前工作区暂无可操作的 Git 仓库。"),
        );
    } else {
        for r in &rows {
            let rn_pull = r.repo_name.clone();
            let rn_push = r.repo_name.clone();
            let rn_merge = r.repo_name.clone();
            let rep_item = last_archive_report
                .as_ref()
                .and_then(|rep| rep.results.iter().find(|x| x.repo_name == r.repo_name));

            step3_card = step3_card.child(
                h_flex()
                    .p_2()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .flex_wrap()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(if r.is_spec_hub {
                                        format!("{} (总仓)", r.repo_name)
                                    } else {
                                        r.repo_name.clone()
                                    }),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .rounded(px(4.))
                                    .bg(theme.secondary)
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(r.branch.clone()),
                            )
                            .when(r.dirty_cnt > 0, |el| {
                                el.child(ui_tokens::status_pill(
                                    format!("未提交 {}", r.dirty_cnt),
                                    &tokens.warning,
                                ))
                            })
                            .when(r.ahead > 0, |el| {
                                el.child(ui_tokens::status_pill(
                                    format!("待推送 ↑{}", r.ahead),
                                    &tokens.info,
                                ))
                            })
                            .when(r.behind > 0, |el| {
                                el.child(ui_tokens::status_pill(
                                    format!("落后 ↓{}", r.behind),
                                    &tokens.warning,
                                ))
                            })
                            .when(r.dirty_cnt == 0 && r.ahead == 0 && r.behind == 0, |el| {
                                el.child(ui_tokens::status_pill("已同步", &tokens.success))
                            })
                            .when_some(
                                rep_item.and_then(|x| x.archive_branch.clone()),
                                |el, abr| el.child(ui_tokens::status_pill(abr, &tokens.info)),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .when(r.behind > 0, |el| {
                                let rn = rn_pull.clone();
                                el.child(
                                    Button::new(SharedString::from(format!(
                                        "archive-s3-pull-{}",
                                        r.repo_name
                                    )))
                                    .secondary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::ArrowDownToLine)
                                    .label(format!("拉取 (↓{})", r.behind))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.pull_workspace_repos(Some(rn.clone()), cx);
                                    })),
                                )
                            })
                            .when(r.ahead > 0, |el| {
                                let rn = rn_push.clone();
                                el.child(
                                    Button::new(SharedString::from(format!(
                                        "archive-s3-push-{}",
                                        r.repo_name
                                    )))
                                    .primary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::ArrowUpFromLine)
                                    .label(format!("推送 (↑{})", r.ahead))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.push_workspace_repos(Some(rn.clone()), cx);
                                    })),
                                )
                            })
                            .when_some(
                                rep_item.and_then(|x| x.mr_url.clone()),
                                |el, url| {
                                    let url_open = url.clone();
                                    el.child(
                                        Button::new(SharedString::from(format!(
                                            "archive-s3-mr-{}",
                                            r.repo_name
                                        )))
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::ExternalLink)
                                        .label("打开 MR")
                                        .tooltip(url)
                                        .on_click(move |_, _, cx| {
                                            cx.open_url(&url_open);
                                        }),
                                    )
                                },
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "archive-s3-merge-{}",
                                    r.repo_name
                                )))
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::GitMerge)
                                .label("合并/分支…")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_git_ops_modal(Some(rn_merge.clone()), cx);
                                })),
                            ),
                    ),
            );
        }
    }
    scroll = scroll.child(step3_card);

    // Step 4：Worktree 与本地分支安全清理
    if ws_is_wt {
        let branch_cleanup_previews: Vec<String> = rows
            .iter()
            .filter(|r| {
                !r.branch.is_empty()
                    && !matches!(
                        r.branch.as_str(),
                        "main" | "master" | "develop" | "dev" | "HEAD"
                    )
            })
            .map(|r| {
                let orig = r.branch.strip_prefix("openspec-archive/").unwrap_or(&r.branch);
                format!("{} ({}、openspec-archive/{})", r.repo_name, orig, orig)
            })
            .collect();

        scroll = scroll.child(
            v_flex()
                .p_3()
                .gap_2()
                .rounded_lg()
                .border_1()
                .border_color(if pending_repo_cnt > 0 {
                    tokens.warning.border
                } else {
                    theme.border
                })
                .bg(ui_tokens::card_surface_bg(&theme))
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_3()
                        .flex_wrap()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .flex_wrap()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child("Step 4 · Worktree 与本地分支安全清理"),
                                )
                                .child(if pending_repo_cnt == 0 {
                                    ui_tokens::status_pill("全部仓库已干净，可安全清理", &tokens.success)
                                } else {
                                    ui_tokens::status_pill(
                                        format!("尚有 {pending_repo_cnt} 仓含未提交或未推送变更"),
                                        &tokens.warning,
                                    )
                                }),
                        )
                        .child(
                            Button::new("archive-step4-cleanup-wt")
                                .danger()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Trash)
                                .label(if busy_del {
                                    "清理中..."
                                } else {
                                    "安全清理 Worktree 及分支"
                                })
                                .disabled(busy_del)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !busy_del {
                                        this.delete_workspace_by_id(pid_del, wid_del, false, cx);
                                    }
                                })),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("安全校验未提交修改、未追踪文件与未推送提交后移除 Worktree 工作区，并一并清理已合并/已推送的本地业务分支与 openspec-archive/ 归档分支（不删远端分支；若存在未提交/未推送改动将弹出强制清理二次确认）。"),
                )
                .when(!branch_cleanup_previews.is_empty(), |el| {
                    el.child(
                        div()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "将同步清理本地分支：{}",
                                branch_cleanup_previews.join("、")
                            )),
                    )
                }),
        );
    }

    v_flex()
        .id("modal-archive-card")
        .relative()
        .occlude()
        .overflow_hidden()
        .w(px(w))
        .h(px(h))
        .max_w(px(1140.))
        .max_h(px(820.))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(if irreversible {
            tokens.danger.fg.opacity(0.45)
        } else {
            theme.border
        })
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .child(
                            Icon::new(LucideIcon::Archive)
                                .size(px(16.))
                                .text_color(theme.primary),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("归档收尾"),
                        )
                        .when_some(slug.clone(), |el, chg| {
                            el.child(ui_tokens::status_pill(chg, &tokens.info))
                        })
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("Rev {}", cfg.revision.max(1))),
                        ),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(
                            Button::new("archive-modal-refresh")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::RefreshCw)
                                .label("刷新状态")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.refresh_diffs(cx);
                                    this.refresh_openspec_snapshot(cx);
                                })),
                        )
                        .child(
                            Button::new("archive-modal-close-x")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::X)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.close_archive_modal(cx);
                                })),
                        ),
                ),
        )
        .when(irreversible, |el| {
            el.child(
                h_flex()
                    .p_2p5()
                    .gap_2()
                    .items_start()
                    .rounded_md()
                    .border_1()
                    .border_color(tokens.danger.border)
                    .bg(tokens.danger.bg)
                    .child(
                        Icon::new(LucideIcon::TriangleAlert)
                            .size(px(15.))
                            .text_color(tokens.danger.fg),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap_0p5()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(tokens.danger.fg)
                                    .child("不可逆物理边界警示：已执行外部归档 / 推送 / MR 动作"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .child("OpenSpec 归档、远端分支推送与 MR 创建属于外部不可逆动作，不支持在界面上伪造一键回退；如需继续修正，请在归档分支或新变更中增量处理。"),
                            ),
                    ),
            )
        })
        .child(scroll)
        .child(
            h_flex()
                .pt_1()
                .justify_between()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .when(can_rollback_to_tasks, |el| {
                            el.child(
                                Button::new("archive-modal-back-to-tasks")
                                    .secondary()
                                    .with_size(Size::Small)
                                    .icon(LucideIcon::RotateCcw)
                                    .label("退回 ③ 任务继续修改")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_active_board_sub_view(BoardSubView::Tasks);
                                        this.close_archive_modal(cx);
                                    })),
                            )
                        }),
                )
                .child(
                    Button::new("archive-modal-close")
                        .secondary()
                        .with_size(Size::Small)
                        .label("关闭")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_archive_modal(cx);
                        })),
                ),
        )
        .child(render_box_resize_grip(
            "archive-modal",
            (860.0, 640.0),
            (640.0, 440.0),
            &theme,
            cx,
        ))
        .into_any_element()
}

/// Proposal 基线快照恢复二次确认框（展示基线与当前磁盘 `proposal.md` 版本对比及 unified diff 预览）
fn render_baseline_restore_confirm_modal(
    app: &mut ArbiterApp,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let (w, h) = app.box_size("baseline-restore", 760.0, 540.0);

    let Some(preview) = app.baseline_restore_preview.clone() else {
        return v_flex()
            .id("modal-baseline-restore-empty-card")
            .relative()
            .occlude()
            .w(px(480.))
            .p_5()
            .gap_3()
            .rounded_xl()
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .shadow_xl()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("恢复 Proposal 基线快照"),
                    )
                    .child(
                        Button::new("baseline-restore-empty-close-x")
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::X)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_baseline_restore_confirm(cx);
                            })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("未找到可用的 Proposal 基线快照预览数据。"),
            )
            .child(
                h_flex().justify_end().child(
                    Button::new("baseline-restore-empty-close")
                        .secondary()
                        .with_size(Size::Small)
                        .label("关闭")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_baseline_restore_confirm(cx);
                        })),
                ),
            )
            .into_any_element();
    };

    let mut diff_box = v_flex()
        .id("modal-baseline-restore-diff-scroll")
        .flex_1()
        .min_h(px(180.))
        .overflow_y_scroll()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .py_1();

    if preview.diff_unified.trim().is_empty() {
        diff_box = diff_box.child(
            div()
                .p_4()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("当前磁盘 proposal.md 与已记录基线快照内容一致，暂无行级差异。"),
        );
    } else {
        for (idx, line) in preview.diff_unified.lines().enumerate() {
            let (bg, fg, is_bold) = if line.starts_with("@@") {
                (tokens.info.bg, tokens.info.fg, true)
            } else if line.starts_with("+++") || line.starts_with("---") {
                (theme.muted.opacity(0.4), theme.muted_foreground, true)
            } else if line.starts_with('+') {
                (tokens.diff_add_bg, tokens.diff_add_fg, false)
            } else if line.starts_with('-') {
                (tokens.diff_del_bg, tokens.diff_del_fg, false)
            } else {
                (theme.transparent, theme.foreground, false)
            };

            diff_box = diff_box.child(
                div()
                    .id(SharedString::from(format!("baseline-diff-line-{idx}")))
                    .w_full()
                    .px_2p5()
                    .py(px(1.5))
                    .bg(bg)
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(fg)
                    .when(is_bold, |el| el.font_weight(FontWeight::SEMIBOLD))
                    .child(if line.is_empty() {
                        " ".to_string()
                    } else {
                        line.to_string()
                    }),
            );
        }
    }

    v_flex()
        .id("modal-baseline-restore-confirm-card")
        .relative()
        .occlude()
        .overflow_hidden()
        .w(px(w))
        .h(px(h))
        .max_w(px(1080.))
        .max_h(px(780.))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(tokens.warning.fg.opacity(0.45))
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .child(
                            Icon::new(LucideIcon::RotateCcw)
                                .size(px(16.))
                                .text_color(tokens.warning.fg),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("确认恢复 Proposal 基线快照"),
                        )
                        .child(ui_tokens::status_pill(
                            preview.change_slug.clone(),
                            &tokens.info,
                        )),
                )
                .child(
                    Button::new("baseline-restore-close-x")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_baseline_restore_confirm(cx);
                        })),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .flex_wrap()
                .child(ui_tokens::status_pill(
                    format!("基线快照: v{}", preview.baseline_version),
                    &tokens.info,
                ))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("→"),
                )
                .child(ui_tokens::status_pill(
                    format!("当前磁盘: v{}", preview.current_version),
                    &tokens.warning,
                ))
                .child(
                    div()
                        .text_xs()
                        .font_family("Menlo")
                        .text_color(tokens.diff_add_fg)
                        .child(format!("+{}", preview.added_lines)),
                )
                .child(
                    div()
                        .text_xs()
                        .font_family("Menlo")
                        .text_color(tokens.diff_del_fg)
                        .child(format!("-{}", preview.removed_lines)),
                ),
        )
        .child(
            h_flex()
                .p_2p5()
                .gap_2()
                .items_start()
                .rounded_md()
                .border_1()
                .border_color(tokens.warning.border)
                .bg(tokens.warning.bg)
                .child(
                    Icon::new(LucideIcon::TriangleAlert)
                        .size(px(14.))
                        .text_color(tokens.warning.fg),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_xs()
                        .text_color(theme.foreground)
                        .child(format!(
                            "确认后将使用基线快照 v{} 覆写当前磁盘 proposal.md（仅恢复提案文档，不会删除任何业务代码），并自动记录回退事件至流转历史。",
                            preview.baseline_version
                        )),
                ),
        )
        .child(diff_box)
        .child(
            h_flex()
                .pt_1()
                .justify_end()
                .items_center()
                .gap_2()
                .child(
                    Button::new("baseline-restore-cancel")
                        .secondary()
                        .with_size(Size::Small)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_baseline_restore_confirm(cx);
                        })),
                )
                .child(
                    Button::new("baseline-restore-confirm")
                        .danger()
                        .with_size(Size::Small)
                        .icon(LucideIcon::RotateCcw)
                        .label("确认恢复至基线快照")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_restore_proposal_baseline_snapshot(cx);
                        })),
                ),
        )
        .child(render_box_resize_grip(
            "baseline-restore",
            (760.0, 540.0),
            (540.0, 380.0),
            &theme,
            cx,
        ))
        .into_any_element()
}
